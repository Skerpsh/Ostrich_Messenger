import { mkdir, readdir, stat, statfs, unlink } from "node:fs/promises";
import path from "node:path";
import { db, withTransaction } from "./database.js";
import { BlobStore, diskStore, s3SettingsFromEnv, s3Store } from "./storage.js";

// Where the encrypted files of messages are kept (see
// migrations/004_attachments.sql).
export const ATTACHMENTS_DIR =
  process.env.ATTACHMENTS_DIR || path.join(__dirname, "..", "data", "attachments");

// 25 MB of file, plus the nonce and tag of its encryption.
export const MAX_ATTACHMENT_BYTES = 25 * 1024 * 1024 + 40;

export const MAX_ATTACHMENTS_PER_MESSAGE = 10;

// How much one user may upload (and copy) per day, so nobody can fill the
// disk for everyone. ATTACHMENT_DAILY_QUOTA_MB in .env, 2 GB by default.
export const DAILY_UPLOAD_BYTES =
  (Number(process.env.ATTACHMENT_DAILY_QUOTA_MB) || 2048) * 1024 * 1024;

// Records an attachment of `userId`, unless their uploads of the last day
// would exceed DAILY_UPLOAD_BYTES with it (false then). One at a time per
// user, so parallel uploads cannot all fit under the same sum. sha256: of
// the file as stored (null if unknown: a copy of an older file).
export async function insertWithinQuota(id: string, userId: string, size: number, sha256: Buffer | null) {
  return withTransaction(async (client) => {
    await client.query("SELECT pg_advisory_xact_lock(hashtext('upload:' || $1))", [userId]);

    const saved = await client.query(
      `
      INSERT INTO attachments (id, uploader_id, size, sha256)
      SELECT $1, $2, $3::int, $5::bytea
      WHERE (
        SELECT COALESCE(SUM(size), 0) FROM attachments
        WHERE uploader_id = $2 AND created_at > NOW() - INTERVAL '1 day'
      ) + $3::int <= $4::bigint
      RETURNING id
      `,
      [id, userId, size, DAILY_UPLOAD_BYTES, sha256],
    );

    return saved.rows.length > 0;
  });
}

// Uploads are refused when less disk space would be left.
const MIN_FREE_BYTES = 1024 * 1024 * 1024;

// Uploads never sent in a message are removed after this long.
const UNLINKED_TTL = "1 day";

// Files without a row are removed once they are this old (younger ones may
// belong to an upload in progress).
const ORPHAN_MIN_AGE_MS = 60 * 60 * 1000;

// hex(SHA-256), as the apps write it in messages and in X-Content-SHA256.
export const SHA256_HEX_RE = /^[0-9a-f]{64}$/;

const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

// Files being written are named "<id>.part" until complete.
export const PART_SUFFIX = ".part";

// The file of an attachment; ids are UUIDs, checked here as well.
export function attachmentPath(id: string) {
  if (!UUID_RE.test(id)) {
    throw new Error("invalid attachment id");
  }

  return path.join(ATTACHMENTS_DIR, id.toLowerCase());
}

// Where files are kept (storage.ts): the disk, or object storage when
// S3_BUCKET is set.
let current: BlobStore | null = null;

export function attachmentStore(): BlobStore {
  if (!current) {
    const disk = diskStore(ATTACHMENTS_DIR, attachmentPath, PART_SUFFIX);
    const s3 = s3SettingsFromEnv();
    current = s3 ? s3Store(s3, disk) : disk;
  }

  return current;
}

// For tests.
export function useAttachmentStore(store: BlobStore | null) {
  current = store;
}

export async function ensureAttachmentsDir() {
  await mkdir(ATTACHMENTS_DIR, { recursive: true, mode: 0o700 });
}

// Whether there is room for a file of `size` bytes (on the disk, where
// each file is written first, also with object storage).
export async function hasRoomFor(size: number) {
  const disk = await statfs(ATTACHMENTS_DIR);

  return disk.bavail * disk.bsize - size > MIN_FREE_BYTES;
}

// Removes uploads never sent, and files whose message is gone.
export async function cleanupAttachments() {
  const expired = await db.query(
    `
    DELETE FROM attachments
    WHERE message_id IS NULL
      AND chat_id IS NULL
      AND created_at < NOW() - INTERVAL '${UNLINKED_TTL}'
      -- Waiting in a message of "If I disappear".
      AND NOT EXISTS (SELECT 1 FROM disappear_messages d WHERE attachments.id = ANY(d.attachments))
    RETURNING id
    `,
  );

  const store = attachmentStore();

  for (const { id } of expired.rows) {
    await store.remove(id);
  }

  const names = await readdir(ATTACHMENTS_DIR);

  // Uploads cut off while being written.
  for (const name of names.filter((n) => n.endsWith(PART_SUFFIX))) {
    await removeIfOld(path.join(ATTACHMENTS_DIR, name));
  }

  const files = names.filter((name) => UUID_RE.test(name));

  for (let i = 0; i < files.length; i += 1000) {
    const batch = files.slice(i, i + 1000);
    const known = await db.query("SELECT id FROM attachments WHERE id = ANY($1::uuid[])", [batch]);
    const ids = new Set(known.rows.map((row) => String(row.id).toLowerCase()));

    for (const name of batch) {
      if (ids.has(name)) {
        continue;
      }

      await removeIfOld(path.join(ATTACHMENTS_DIR, name));
    }
  }

  // Object storage: files without a row (their message was deleted).
  if (store.listOlder) {
    for await (const batch of store.listOlder(new Date(Date.now() - ORPHAN_MIN_AGE_MS))) {
      const valid = batch.filter((id) => UUID_RE.test(id));
      const known = await db.query("SELECT id FROM attachments WHERE id = ANY($1::uuid[])", [valid]);
      const ids = new Set(known.rows.map((row) => String(row.id).toLowerCase()));

      for (const id of valid.filter((id) => !ids.has(id.toLowerCase()))) {
        await store.remove(id);
      }
    }
  }
}

async function removeIfOld(file: string) {
  const info = await stat(file).catch(() => null);

  if (info && Date.now() - info.mtimeMs > ORPHAN_MIN_AGE_MS) {
    await unlink(file).catch(() => {});
  }
}
