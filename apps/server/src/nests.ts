import crypto from "node:crypto";
import { lookup } from "node:dns/promises";
import { BlockList, isIP } from "node:net";
import { makeLink, linkKey, linkKeyFromPublic, LINK_TTL_SECONDS, LinkKey } from "./blob-links.js";
import { db, withTransaction } from "./database.js";

// Ostrich Nest, stage 1: volunteer nodes ("nests") that keep copies of
// encrypted files and serve them to the apps, so that downloads do not all
// come from this server. The originals always stay here: a nest only takes
// download traffic, and if every nest vanished nothing would be lost.
//
// Off unless NESTS=on. The protocol (also in Ostrich_Nest, docs/protocol.md):
//
// - A nest makes an Ed25519 key and signs every request with it
//   (verifyNestRequest). It registers its public address and how much disk
//   it offers, and is told its id.
// - On each heartbeat (every minute) this server checks, while it has not
//   yet, that the nest answers at its address with a signature of a fresh
//   challenge. Then it hands the nest work: files to fetch (through the
//   same short-lived links the apps use, so a nest gets nothing an app
//   could not) and copies to drop (files deleted here).
// - An app that asks for a download link gets, next to it, links to up to
//   three nests that hold the file (mirrorsFor). It checks the file's
//   SHA-256, which the end-to-end encrypted message carries, and falls back
//   to this server on any problem; with "Use only the main server" on it
//   never asks a nest.
//
// A nest link is signed with the key that signs this server's own download
// links, over a message of its own, so that nests check links with the
// public key alone (GET /api/blobs/key) and cannot make them:
//
//   message   = "ostrich/v1 nest link" 0 hex(sha256) 0 expires
//   path      = /b/<hex(sha256)>?e=<expires>&s=<base64url(signature)>
//
// Shared vectors: shared/test-vectors/nests.json.

export const PROTOCOL = 1;

export type NestSettings = {
  enabled: boolean;
  // If set, registering needs it (X-Nest-Join): only nests the project
  // invited can join, while there are few.
  joinToken?: string;
  // How many nests are given each file.
  copies: number;
  // Only files at most this old are given to nests (the most downloaded).
  maxAgeDays: number;
  // Lets nests use http:// and private addresses: for trying it locally.
  allowPrivate: boolean;
};

export function nestSettingsFromEnv(env = process.env): NestSettings {
  return {
    enabled: env.NESTS === "on",
    joinToken: env.NEST_JOIN_TOKEN || undefined,
    copies: Math.max(1, Math.min(10, Number(env.NEST_COPIES) || 2)),
    maxAgeDays: Math.max(1, Number(env.NEST_MAX_AGE_DAYS) || 30),
    allowPrivate: env.NEST_ALLOW_PRIVATE === "1",
  };
}

let settings: NestSettings | null = null;

export function nestSettings() {
  settings ??= nestSettingsFromEnv();
  return settings;
}

// For tests.
export function useNestSettings(value: NestSettings | null) {
  settings = value;
}

// A heartbeat is due every HEARTBEAT_SECONDS; a nest silent for longer
// than OFFLINE_AFTER is not offered to the apps.
export const HEARTBEAT_SECONDS = 60;
const OFFLINE_AFTER = "3 minutes";
// A file given to a nest and not stored by then is given again.
const ASSIGNMENT_TTL = "15 minutes";
// An active nest is checked again this often.
const RECHECK_MS = 30 * 60 * 1000;
// Most files given at one heartbeat, and most copies to drop.
const FETCH_BATCH = 100;
const DROP_BATCH = 500;
// Mirrors offered for one file.
const MIRRORS = 3;
// How far a request's time may be from this server's.
const REQUEST_SKEW_SECONDS = 120;

const SIGNED_REQUEST = "ostrich/v1 nest request";
const SIGNED_CHECK = "ostrich/v1 nest check";
const SIGNED_LINK = "ostrich/v1 nest link";

export const SHA256_HEX = /^[0-9a-f]{64}$/;

const sha256 = (data: Buffer | string) => crypto.createHash("sha256").update(data).digest();

// --- Signatures ---------------------------------------------------------

// What a nest signs for a request: its method, path with query, time
// (unix seconds) and the SHA-256 of its body (of nothing, without one).
export function requestMessage(method: string, path: string, time: number, body: Buffer) {
  return Buffer.from(
    `${SIGNED_REQUEST}\0${method.toUpperCase()}\0${path}\0${time}\0${sha256(body).toString("hex")}`,
    "utf8",
  );
}

export type NestAuth = { id: string; time: number; signature: Buffer };

// Authorization: Nest <id or "new">.<time>.<base64url(signature)>
export function parseNestAuth(header: string | undefined): NestAuth | null {
  const match = /^Nest ([0-9a-f-]{36}|new)\.(\d{1,12})\.([A-Za-z0-9_-]{86})$/.exec(header ?? "");

  if (!match) {
    return null;
  }

  return { id: match[1], time: Number(match[2]), signature: Buffer.from(match[3], "base64url") };
}

export function verifyRequest(
  publicKey: Buffer,
  auth: NestAuth,
  method: string,
  path: string,
  body: Buffer,
  now = Math.floor(Date.now() / 1000),
) {
  if (publicKey.length !== 32 || Math.abs(now - auth.time) > REQUEST_SKEW_SECONDS) {
    return false;
  }

  return crypto.verify(null, requestMessage(method, path, auth.time, body), linkKeyFromPublic(publicKey), auth.signature);
}

export function checkMessage(challenge: string) {
  return Buffer.from(`${SIGNED_CHECK}\0${challenge}`, "utf8");
}

export function nestLinkMessage(hash: string, expires: number) {
  return Buffer.from(`${SIGNED_LINK}\0${hash}\0${expires}`, "utf8");
}

export function signNestLink(key: LinkKey, hash: string, expires: number) {
  return crypto.sign(null, nestLinkMessage(hash, expires), key.privateKey).toString("base64url");
}

// --- Addresses ----------------------------------------------------------

const PRIVATE = new BlockList();

for (const [net, prefix] of [
  ["0.0.0.0", 8],
  ["10.0.0.0", 8],
  ["100.64.0.0", 10],
  ["127.0.0.0", 8],
  ["169.254.0.0", 16],
  ["172.16.0.0", 12],
  ["192.0.0.0", 24],
  ["192.168.0.0", 16],
  ["198.18.0.0", 15],
  ["224.0.0.0", 3],
] as const) {
  PRIVATE.addSubnet(net, prefix, "ipv4");
}

for (const [net, prefix] of [
  ["::", 127],
  ["64:ff9b::", 96],
  ["fc00::", 7],
  ["fe80::", 10],
  ["ff00::", 8],
] as const) {
  PRIVATE.addSubnet(net, prefix, "ipv6");
}

// IPv4-mapped IPv6 addresses (::ffff:a.b.c.d) are checked as the IPv4
// address they carry: BlockList compares the two families with each other.
export function isPrivateAddress(address: string) {
  const mapped = /^::ffff:(\d+\.\d+\.\d+\.\d+)$/i.exec(address);

  if (mapped) {
    return isPrivateAddress(mapped[1]);
  }

  const family = isIP(address);
  return family === 0 || PRIVATE.check(address, family === 4 ? "ipv4" : "ipv6");
}

// The origin a nest is reached at, or why it cannot be one: https, no
// user, path or query. http:// only with allowPrivate (trying it locally).
export function nestOrigin(value: string, allowPrivate: boolean): { origin: string } | { error: string } {
  let url: URL;

  try {
    url = new URL(value);
  } catch {
    return { error: "url must be an address like https://nest.example.org" };
  }

  if (url.protocol !== "https:" && !(allowPrivate && url.protocol === "http:")) {
    return { error: "A nest must be reached over https" };
  }

  if (url.username || url.password || url.search || url.hash || (url.pathname !== "/" && url.pathname !== "")) {
    return { error: "url must be an origin, with no path or query" };
  }

  return { origin: url.origin };
}

// Whether this server may connect to the nest's host: not to its own
// network, unless allowPrivate. Checked again at each connection.
async function publicHost(origin: string, allowPrivate: boolean) {
  if (allowPrivate) {
    return true;
  }

  const host = new URL(origin).hostname.replace(/^\[|\]$/g, "");

  try {
    const addresses = isIP(host) ? [{ address: host }] : await lookup(host, { all: true });
    return addresses.length > 0 && addresses.every(({ address }) => !isPrivateAddress(address));
  } catch {
    return false;
  }
}

// --- Reachability -------------------------------------------------------

// Whether the nest answers at its address, signing a fresh challenge with
// its key (so an address cannot be claimed for someone else's nest).
export async function checkReachable(origin: string, publicKey: Buffer, allowPrivate: boolean) {
  if (!(await publicHost(origin, allowPrivate))) {
    return false;
  }

  const challenge = crypto.randomBytes(16).toString("hex");

  try {
    const response = await fetch(`${origin}/nest/v1/check?c=${challenge}`, {
      redirect: "manual",
      signal: AbortSignal.timeout(5000),
    });

    if (!response.ok) {
      return false;
    }

    const text = await response.text();

    if (text.length > 4096) {
      return false;
    }

    const answer = JSON.parse(text) as { signature?: unknown };

    if (typeof answer.signature !== "string" || !/^[A-Za-z0-9_-]{86}$/.test(answer.signature)) {
      return false;
    }

    return crypto.verify(
      null,
      checkMessage(challenge),
      linkKeyFromPublic(publicKey),
      Buffer.from(answer.signature, "base64url"),
    );
  } catch {
    return false;
  }
}

// For tests: a stand-in for checkReachable.
let reach = checkReachable;

export function useReachabilityCheck(check: typeof checkReachable | null) {
  reach = check ?? checkReachable;
}

// --- Nests --------------------------------------------------------------

export type Nest = {
  id: string;
  public_key: Buffer;
  url: string;
  state: "checking" | "active" | "unreachable" | "paused";
  checked_at: Date | null;
  capacity_bytes: string;
};

export async function findNest(id: string): Promise<Nest | null> {
  const { rows } = await db.query("SELECT * FROM nests WHERE id = $1", [id]);
  return rows[0] ?? null;
}

export async function registerNest(publicKey: Buffer, origin: string, capacity: number, version: string) {
  // Registering again with the same key (its data was kept) keeps the id.
  const { rows } = await db.query(
    `
    INSERT INTO nests (id, public_key, url, capacity_bytes, version)
    VALUES ($1, $2, $3, $4, $5)
    ON CONFLICT (public_key) DO UPDATE
      SET url = EXCLUDED.url, capacity_bytes = EXCLUDED.capacity_bytes, version = EXCLUDED.version,
          state = 'checking', checked_at = NULL, last_seen_at = NOW()
    RETURNING id
    `,
    [crypto.randomUUID(), publicKey, origin, capacity, version],
  );

  return rows[0].id as string;
}

export async function leaveNest(id: string) {
  await db.query("DELETE FROM nests WHERE id = $1", [id]);
}

export type Heartbeat = {
  capacity_bytes: number;
  used_bytes: number;
  // Since the last heartbeat that was answered.
  served_bytes: number;
  served_count: number;
  // Everything the nest holds: sent after it starts, replaces what this
  // server knows.
  inventory?: string[];
  // Since the last heartbeat that was answered.
  stored?: string[];
  failed?: string[];
  dropped?: string[];
  // It is shutting down: take it out of the lists now.
  stopping?: boolean;
};

export type Work = {
  state: Nest["state"];
  interval_s: number;
  // Files to fetch: url is a download link under this server's address.
  fetch: { sha256: string; size: number; url: string }[];
  // Copies to delete.
  drop: string[];
};

const hashes = (list: string[] | undefined) => (list ?? []).filter((h) => SHA256_HEX.test(h)).map((h) => Buffer.from(h, "hex"));

export async function heartbeat(nest: Nest, beat: Heartbeat, now = new Date()): Promise<Work> {
  const s = nestSettings();
  let state: Nest["state"] = "active";
  let checked = false;

  if (beat.stopping) {
    state = "paused";
  } else if (
    nest.state !== "active" ||
    !nest.checked_at ||
    now.getTime() - new Date(nest.checked_at).getTime() > RECHECK_MS
  ) {
    state = (await reach(nest.url, nest.public_key, s.allowPrivate)) ? "active" : "unreachable";
    checked = true;
  }

  await withTransaction(async (client) => {
    await client.query(
      `
      UPDATE nests
      SET state = $2, capacity_bytes = $3, used_bytes = $4,
          served_bytes = served_bytes + $5, served_count = served_count + $6,
          last_seen_at = NOW(), checked_at = CASE WHEN $7 THEN NOW() ELSE checked_at END
      WHERE id = $1
      `,
      [nest.id, state, beat.capacity_bytes, beat.used_bytes, beat.served_bytes, beat.served_count, checked],
    );

    if (beat.inventory) {
      const held = hashes(beat.inventory);
      // Only what it was given counts; anything else it should drop.
      await client.query("DELETE FROM nest_blobs WHERE nest_id = $1 AND NOT (sha256 = ANY($2::bytea[]))", [
        nest.id,
        held,
      ]);
      await client.query("UPDATE nest_blobs SET stored = TRUE WHERE nest_id = $1 AND sha256 = ANY($2::bytea[])", [
        nest.id,
        held,
      ]);
    }

    await client.query("UPDATE nest_blobs SET stored = TRUE WHERE nest_id = $1 AND sha256 = ANY($2::bytea[])", [
      nest.id,
      hashes(beat.stored),
    ]);
    await client.query("DELETE FROM nest_blobs WHERE nest_id = $1 AND sha256 = ANY($2::bytea[])", [
      nest.id,
      [...hashes(beat.failed), ...hashes(beat.dropped)],
    ]);
    await client.query(
      `DELETE FROM nest_blobs WHERE nest_id = $1 AND NOT stored AND assigned_at < NOW() - INTERVAL '${ASSIGNMENT_TTL}'`,
      [nest.id],
    );
  });

  const drop = new Set<string>();

  // Copies of files gone from here (the message was deleted, or the file
  // expired).
  const gone = await db.query(
    `
    SELECT nb.sha256 FROM nest_blobs nb
    WHERE nb.nest_id = $1
      AND NOT EXISTS (SELECT 1 FROM attachments a WHERE a.sha256 = nb.sha256)
    LIMIT ${DROP_BATCH}
    `,
    [nest.id],
  );

  for (const { sha256: hash } of gone.rows) {
    drop.add((hash as Buffer).toString("hex"));
  }

  // Files it holds that it was never given (or no longer is).
  if (beat.inventory) {
    const known = await db.query("SELECT sha256 FROM nest_blobs WHERE nest_id = $1", [nest.id]);
    const given = new Set(known.rows.map((row) => (row.sha256 as Buffer).toString("hex")));

    for (const hash of beat.inventory) {
      if (SHA256_HEX.test(hash) && !given.has(hash) && drop.size < DROP_BATCH) {
        drop.add(hash);
      }
    }
  }

  const fetch = state === "active" ? await assign(nest.id, beat) : [];

  return { state, interval_s: HEARTBEAT_SECONDS, fetch, drop: [...drop] };
}

// Files for the nest to fetch: the newest files sent in messages that
// fewer than `copies` live nests hold, that this one does not, and that
// fit in the space it has left.
async function assign(nestId: string, beat: Heartbeat) {
  const s = nestSettings();
  const pending = await db.query(
    `
    SELECT COALESCE(SUM(sz), 0)::bigint AS bytes FROM (
      SELECT (SELECT size FROM attachments a WHERE a.sha256 = nb.sha256 LIMIT 1) AS sz
      FROM nest_blobs nb WHERE nb.nest_id = $1 AND NOT nb.stored
    ) p
    `,
    [nestId],
  );
  let room = beat.capacity_bytes - beat.used_bytes - Number(pending.rows[0].bytes);

  if (room <= 0) {
    return [];
  }

  const candidates = await db.query(
    `
    SELECT id, sha256, size FROM (
      SELECT DISTINCT ON (a.sha256) a.id, a.sha256, a.size, a.created_at
      FROM attachments a
      WHERE a.sha256 IS NOT NULL
        AND (a.message_id IS NOT NULL OR a.chat_id IS NOT NULL)
        AND a.created_at > NOW() - make_interval(days => $2::int)
        AND NOT EXISTS (SELECT 1 FROM nest_blobs nb WHERE nb.nest_id = $1 AND nb.sha256 = a.sha256)
        AND (
          SELECT COUNT(*) FROM nest_blobs nb JOIN nests n ON n.id = nb.nest_id
          WHERE nb.sha256 = a.sha256
            AND n.state = 'active'
            AND n.last_seen_at > NOW() - INTERVAL '${OFFLINE_AFTER}'
        ) < $3
      ORDER BY a.sha256, a.created_at DESC
    ) c
    ORDER BY created_at DESC
    LIMIT ${FETCH_BATCH * 4}
    `,
    [nestId, s.maxAgeDays, s.copies],
  );

  const chosen: { id: string; hash: Buffer; size: number }[] = [];

  for (const row of candidates.rows) {
    if (chosen.length >= FETCH_BATCH) {
      break;
    }

    if (row.size <= room) {
      room -= row.size;
      chosen.push({ id: row.id, hash: row.sha256, size: row.size });
    }
  }

  if (chosen.length === 0) {
    return [];
  }

  await db.query(
    `
    INSERT INTO nest_blobs (nest_id, sha256)
    SELECT $1, UNNEST($2::bytea[])
    ON CONFLICT DO NOTHING
    `,
    [nestId, chosen.map((c) => c.hash)],
  );

  return Promise.all(
    chosen.map(async (c) => ({ sha256: c.hash.toString("hex"), size: c.size, url: (await makeLink(c.id)).url })),
  );
}

// Links to up to three live nests that hold the file with this hash, in a
// random order.
export async function mirrorsFor(hash: Buffer | null, now = Math.floor(Date.now() / 1000)) {
  if (!nestSettings().enabled || !hash) {
    return [];
  }

  const { rows } = await db.query(
    `
    SELECT n.id, n.url FROM nest_blobs nb JOIN nests n ON n.id = nb.nest_id
    WHERE nb.sha256 = $1 AND nb.stored
      AND n.state = 'active'
      AND n.last_seen_at > NOW() - INTERVAL '${OFFLINE_AFTER}'
    ORDER BY random()
    LIMIT ${MIRRORS}
    `,
    [hash],
  );

  if (rows.length === 0) {
    return [];
  }

  const key = await linkKey();
  const hex = hash.toString("hex");
  const expires = now + LINK_TTL_SECONDS;
  const signature = signNestLink(key, hex, expires);

  return rows.map((row) => ({ nest: row.id as string, url: `${row.url}/b/${hex}?e=${expires}&s=${signature}` }));
}

// An app could not download from a nest. Counted, for the operator and
// for stage 2's scores; one report does not take a file away from a nest.
export async function reportFailure(nestId: string) {
  await db.query("UPDATE nests SET failures = failures + 1 WHERE id = $1", [nestId]);
}

// For the monitoring: nests by state, and what they served.
export async function nestStats() {
  const { rows } = await db.query(
    `
    SELECT
      COUNT(*) FILTER (WHERE state = 'active' AND last_seen_at > NOW() - INTERVAL '${OFFLINE_AFTER}')::int AS live,
      COUNT(*)::int AS registered,
      COALESCE(SUM(served_bytes), 0)::text AS served_bytes,
      COALESCE(SUM(served_count), 0)::text AS served_count
    FROM nests
    `,
  );

  return {
    live: rows[0].live as number,
    registered: rows[0].registered as number,
    servedBytes: Number(rows[0].served_bytes),
    servedCount: Number(rows[0].served_count),
  };
}
