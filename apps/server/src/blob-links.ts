import crypto from "node:crypto";
import { db } from "./database.js";

// Short-lived download links for encrypted files (Ostrich Nest, stage 0).
//
// An app that may read a file asks for a link (GET /api/attachments/:id/link)
// and downloads from it without its session token. The link names only the
// file and when it expires, signed by the server with Ed25519:
//
//   message   = "ostrich/v1 blob link" 0 id 0 expires (unix seconds, decimal)
//   signature = base64url(Ed25519(seed, message))
//   path      = /api/blobs/<id>?e=<expires>&s=<signature>
//
// So a link carries no user id, cannot be changed to another file or a later
// time, and stops working within minutes. Ed25519 rather than an HMAC so
// that volunteer nests can later check links with the public key alone
// (GET /api/blobs/key) and cannot make links of their own. Shared vector:
// shared/test-vectors/blob-links.json.

// How long a link works. Long enough to start a slow download; a download
// that has started is not cut off when its link expires.
export const LINK_TTL_SECONDS = 5 * 60;

const SIGNED = "ostrich/v1 blob link";
const KEY_NAME = "blob_link_ed25519_seed";

// PKCS#8 / SPKI wrappers of a raw Ed25519 seed or public key.
const PKCS8_PREFIX = Buffer.from("302e020100300506032b657004220420", "hex");
const SPKI_PREFIX = Buffer.from("302a300506032b6570032100", "hex");

export type LinkKey = { privateKey: crypto.KeyObject; publicKey: crypto.KeyObject; raw: Buffer };

export function linkKeyFromSeed(seed: Buffer): LinkKey {
  if (seed.length !== 32) {
    throw new Error("an Ed25519 seed is 32 bytes");
  }

  const privateKey = crypto.createPrivateKey({
    key: Buffer.concat([PKCS8_PREFIX, seed]),
    format: "der",
    type: "pkcs8",
  });
  const publicKey = crypto.createPublicKey(privateKey);
  const raw = publicKey.export({ format: "der", type: "spki" }).subarray(SPKI_PREFIX.length);

  return { privateKey, publicKey, raw };
}

export function linkKeyFromPublic(raw: Buffer) {
  return crypto.createPublicKey({ key: Buffer.concat([SPKI_PREFIX, raw]), format: "der", type: "spki" });
}

const message = (id: string, expires: number) => Buffer.from(`${SIGNED}\0${id.toLowerCase()}\0${expires}`, "utf8");

export function signLink(key: LinkKey, id: string, expires: number) {
  return crypto.sign(null, message(id, expires), key.privateKey).toString("base64url");
}

// Whether `signature` is the server's for this file until `expires`, and the
// link has not expired at `now` (unix seconds). A link that claims to last
// much longer than links are made for is refused too.
export function checkLink(
  publicKey: crypto.KeyObject,
  id: string,
  expires: number,
  signature: string,
  now = Math.floor(Date.now() / 1000),
) {
  if (!Number.isSafeInteger(expires) || expires < now || expires > now + 2 * LINK_TTL_SECONDS) {
    return false;
  }

  if (!/^[A-Za-z0-9_-]{86}$/.test(signature)) {
    return false;
  }

  return crypto.verify(null, message(id, expires), publicKey, Buffer.from(signature, "base64url"));
}

let loaded: Promise<LinkKey> | null = null;

// The server's key: made once, on first use, and kept in the database so
// that every process (and every restart) signs with the same one.
export function linkKey(): Promise<LinkKey> {
  loaded ??= (async () => {
    await db.query("INSERT INTO server_keys (name, value) VALUES ($1, $2) ON CONFLICT (name) DO NOTHING", [
      KEY_NAME,
      crypto.randomBytes(32),
    ]);
    const { rows } = await db.query("SELECT value FROM server_keys WHERE name = $1", [KEY_NAME]);

    return linkKeyFromSeed(rows[0].value as Buffer);
  })();

  loaded.catch(() => {
    loaded = null;
  });

  return loaded;
}

// A new link to the file `id`, as a path under the API's address.
export async function makeLink(id: string, now = Math.floor(Date.now() / 1000)) {
  const expires = now + LINK_TTL_SECONDS;
  const signature = signLink(await linkKey(), id, expires);

  return {
    url: `/api/blobs/${id.toLowerCase()}?e=${expires}&s=${signature}`,
    expires_at: new Date(expires * 1000).toISOString(),
  };
}
