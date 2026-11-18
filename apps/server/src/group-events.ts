import crypto from "node:crypto";
import type { PoolClient } from "pg";
import { db } from "./database.js";

// Signed group members: each change to who is in a group comes from the app
// that made it as an event signed with its account's signing key, tied to
// the one before by its hash (the format and rules:
// apps/mobile-web/src/crypto/group-chain.ts). The apps check the chain and
// wrap the group's keys only for members it proves. Here it is checked too,
// so that a broken app cannot break a group: the event must be the next one,
// be signed by the user, and describe exactly the change made with it.

const PREFIX = "ostrich/v1 group event";

export type SignedEvent = { seq: number; body: string; sig: string };

// What the change must say: the start's members, or another event's payload.
export type Expected =
  | { type: "start"; members: Map<string, string> }
  | { type: "add" | "remove" | "role"; payload: string };

export const STALE = "The group has changed: load it and try again";
export const UPDATE = "Update Ostrich to change this group";

export const EVENT_SCHEMA = {
  type: "object",
  required: ["seq", "body", "sig"],
  properties: {
    seq: { type: "integer", minimum: 0 },
    body: { type: "string", maxLength: 16384 },
    sig: { type: "string", pattern: "^[A-Za-z0-9+/]{86}==$" },
  },
} as const;

// A member as the start event writes them: "id,role,public key,signing key".
export const memberEntry = (row: { id: string; role: string; public_key: string; signing_key: string | null }) =>
  `${row.id.toLowerCase()},${row.role},${row.public_key},${row.signing_key ?? ""}`;

export const addPayload = (row: { id: string; public_key: string; signing_key: string | null }) =>
  `${row.id.toLowerCase()},${row.public_key},${row.signing_key ?? ""}`;

export function eventHash(event: { body: string; sig: string }) {
  return crypto
    .createHash("sha256")
    .update(Buffer.concat([Buffer.from(event.body, "utf8"), Buffer.from(event.sig, "base64")]))
    .digest("base64");
}

export function signatureValid(signingKey: string, body: string, sig: string) {
  try {
    const key = crypto.createPublicKey({
      key: { kty: "OKP", crv: "Ed25519", x: Buffer.from(signingKey, "base64").toString("base64url") },
      format: "jwk",
    });

    return crypto.verify(null, Buffer.from(body, "utf8"), key, Buffer.from(sig, "base64"));
  } catch {
    return false;
  }
}

// The next event's seq and prev, or null before the group's start.
export async function chainHead(client: PoolClient | typeof db, chatId: string) {
  const last = await client.query(
    "SELECT seq, body, sig FROM group_events WHERE chat_id = $1 ORDER BY seq DESC LIMIT 1",
    [chatId],
  );

  return last.rows[0] ? { seq: last.rows[0].seq + 1, head: eventHash(last.rows[0]) } : null;
}

// Stores the event of a change the user makes; why not, if it is refused
// (STALE: someone else changed the group first).
export async function appendEvent(
  client: PoolClient,
  chatId: string,
  actorId: string,
  event: SignedEvent | undefined,
  expected: Expected,
): Promise<string | null> {
  if (!event) {
    return UPDATE;
  }

  const head = await chainHead(client, chatId);

  if (expected.type === "start" ? head !== null : head === null) {
    return expected.type === "start" ? STALE : "Sign the group's members first";
  }

  const fields = event.body.split("\n");
  const seq = head?.seq ?? 0;

  if (
    fields.length !== 7 ||
    fields[0] !== PREFIX ||
    fields[1] !== chatId.toLowerCase() ||
    fields[4] !== expected.type ||
    fields[5] !== actorId.toLowerCase()
  ) {
    return "This event is not for this change";
  }

  if (event.seq !== seq || fields[2] !== String(seq) || fields[3] !== (head?.head ?? "")) {
    return STALE;
  }

  const payload = fields[6];

  if (expected.type === "start") {
    const entries = payload.split(";");
    const wanted = expected.members;

    if (entries.length !== wanted.size || new Set(entries).size !== entries.length || entries.some((e) => wanted.get(e.split(",")[0]) !== e)) {
      return STALE;
    }
  } else if (payload !== expected.payload) {
    return STALE;
  }

  const signer = await client.query("SELECT signing_key FROM users WHERE id = $1", [actorId]);
  const signingKey = signer.rows[0]?.signing_key;

  if (!signingKey || !signatureValid(signingKey, event.body, event.sig)) {
    return "The event's signature is wrong";
  }

  await client.query("INSERT INTO group_events (chat_id, seq, body, sig) VALUES ($1, $2, $3, $4)", [
    chatId,
    seq,
    event.body,
    event.sig,
  ]);

  return null;
}

// The server's own event when a member leaves or their account is deleted
// (unsigned: it only takes access away); its seq. Nothing before the
// group's start.
export async function writeGone(client: PoolClient, chatId: string, userId: string) {
  const head = await chainHead(client, chatId);

  if (!head) {
    return undefined;
  }

  const body = [PREFIX, chatId.toLowerCase(), String(head.seq), head.head, "gone", userId.toLowerCase(), ""].join("\n");

  await client.query("INSERT INTO group_events (chat_id, seq, body, sig) VALUES ($1, $2, $3, '')", [
    chatId,
    head.seq,
    body,
  ]);

  return head.seq;
}

// The members in the chain's order of joining, which decides who becomes
// the owner when the owner goes (as the apps do); null before the start.
export async function chainOrder(client: PoolClient, chatId: string): Promise<string[] | null> {
  const events = await client.query("SELECT body FROM group_events WHERE chat_id = $1 ORDER BY seq", [chatId]);

  if (events.rows.length === 0) {
    return null;
  }

  let order: string[] = [];

  for (const { body } of events.rows) {
    const [, , , , type, actor, payload] = body.split("\n");
    const id = payload.split(",")[0];

    if (type === "start") {
      order = payload.split(";").map((entry: string) => entry.split(",")[0]);
    } else if (type === "add" && !order.includes(id)) {
      order.push(id);
    } else if (type === "remove") {
      order = order.filter((m) => m !== id);
    } else if (type === "gone") {
      order = order.filter((m) => m !== actor);
    }
  }

  return order;
}
