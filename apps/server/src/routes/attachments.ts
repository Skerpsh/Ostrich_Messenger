import { unlink } from "node:fs/promises";
import { createWriteStream } from "node:fs";
import { Readable } from "node:stream";
import crypto from "node:crypto";
import { Transform } from "node:stream";
import { pipeline } from "node:stream/promises";
import { FastifyInstance, FastifyReply } from "fastify";
import {
  attachmentPath,
  attachmentStore,
  hasRoomFor,
  insertWithinQuota,
  MAX_ATTACHMENT_BYTES,
  PART_SUFFIX,
  SHA256_HEX_RE,
} from "../attachments.js";
import { checkLink, linkKey, makeLink } from "../blob-links.js";
import { db, isPgError, PG_UNIQUE_VIOLATION } from "../database.js";
import { metrics } from "../metrics.js";
import { authenticate } from "../middleware/auth.js";
import { mirrorsFor } from "../nests.js";

// Encrypted files of messages: upload, copy (forwarding), download. The
// client encrypts a file before uploading it and chooses its id; the file
// is linked to a message when the message is sent (messages.ts). Downloads
// go either through the session (GET /api/attachments/:id, older apps) or
// through a short-lived signed link that carries no user id
// (blob-links.ts).

const uploadRateLimit = {
  rateLimit: {
    max: 30,
    timeWindow: "1 minute",
  },
};

// Chats show many pictures at once.
const downloadRateLimit = {
  rateLimit: {
    max: 300,
    timeWindow: "1 minute",
  },
};

const idParams = {
  type: "object",
  required: ["id"],
  properties: { id: { type: "string", format: "uuid" } },
} as const;

// SQL: whether user $2 may read attachment $1: they uploaded it, it is in
// a message of a chat they are in (and have not cleared), or it is the
// photo of a group they are in.
const CAN_READ = `
  SELECT a.size, a.sha256
  FROM attachments a
  LEFT JOIN messages m ON m.id = a.message_id
  WHERE a.id = $1
    AND (
      a.uploader_id = $2
      OR EXISTS (
        SELECT 1 FROM chat_members cm
        WHERE cm.chat_id = m.chat_id
          -- Or a room's persona of theirs (rooms.ts).
          AND cm.user_id IN (SELECT id FROM users WHERE id = $2 OR persona_of = $2)
          AND (cm.cleared_at IS NULL OR m.created_at > cm.cleared_at)
      )
      OR EXISTS (
        SELECT 1 FROM chat_members cm
        WHERE cm.chat_id = a.chat_id
          AND cm.user_id = $2
      )
    )
`;

const NOT_FOUND = "Attachment not found";
const ID_TAKEN = "An attachment with this id already exists";
const OVER_QUOTA = "You have uploaded too much today, try again tomorrow";
const TOO_LARGE = "The file is too large";
const HASH_MISMATCH = "The file arrived damaged, send it again";

class TooLarge extends Error {}

// Passes at most `max` bytes through, counting and hashing them.
function byteLimit(max: number) {
  let total = 0;
  const hash = crypto.createHash("sha256");

  const counter = new Transform({
    transform(chunk: Buffer, _encoding, callback) {
      total += chunk.length;
      hash.update(chunk);
      callback(total > max ? new TooLarge() : null, chunk);
    },
  });

  return { counter, size: () => total, sha256: () => hash.digest() };
}

export default async function attachmentsRoutes(server: FastifyInstance) {
  // The body is streamed to disk by the route (after authentication), not
  // held in memory.
  server.addContentTypeParser("application/octet-stream", (_request, payload, done) => done(null, payload));

  // UPLOAD an encrypted file under the id the client chose.
  server.put<{ Params: { id: string }; Body: NodeJS.ReadableStream }>(
    "/api/attachments/:id",
    {
      preHandler: authenticate,
      config: uploadRateLimit,
      schema: { params: idParams },
    },
    async (request, reply) => {
      const { id } = request.params;
      const body = request.body;

      if (!body || typeof body.pipe !== "function") {
        return reply.status(415).send({ error: "Send the file as application/octet-stream" });
      }

      // hex(SHA-256) of the file, sent by apps that put it in the message
      // too: a file that arrives otherwise is refused, not stored.
      const expected = request.headers["x-content-sha256"];

      if (expected !== undefined && (typeof expected !== "string" || !SHA256_HEX_RE.test(expected))) {
        return reply.status(400).send({ error: "X-Content-SHA256 must be 64 lowercase hex digits" });
      }

      const declared = Number(request.headers["content-length"] ?? NaN);

      if (declared > MAX_ATTACHMENT_BYTES) {
        return reply.status(413).send({ error: TOO_LARGE });
      }

      if (!(await hasRoomFor(Number.isFinite(declared) ? declared : MAX_ATTACHMENT_BYTES))) {
        request.log.error("attachments: not enough disk space");
        return reply.status(507).send({ error: "The server is out of space, try later" });
      }

      // Answered before taking the file: clients upload again when an
      // answer got lost.
      if ((await db.query("SELECT 1 FROM attachments WHERE id = $1", [id])).rows.length > 0) {
        return reply.status(409).send({ error: ID_TAKEN });
      }

      const file = attachmentPath(id);
      // Unique per request: two uploads of one id do not share it.
      const part = `${file}.${crypto.randomBytes(8).toString("hex")}${PART_SUFFIX}`;
      const limit = byteLimit(MAX_ATTACHMENT_BYTES);

      try {
        // Written aside and renamed, so a file is never seen half written.
        await pipeline(body, limit.counter, createWriteStream(part, { mode: 0o600 }));
      } catch (error) {
        await unlink(part).catch(() => {});

        if (error instanceof TooLarge) {
          return reply.status(413).send({ error: TOO_LARGE });
        }

        throw error;
      }

      const size = limit.size();
      const sha256 = limit.sha256();
      let saved;

      try {
        if (size === 0) {
          await unlink(part).catch(() => {});
          return reply.status(415).send({ error: "Send the file as application/octet-stream" });
        }

        if (expected !== undefined && sha256.toString("hex") !== expected) {
          await unlink(part).catch(() => {});
          return reply.status(400).send({ error: HASH_MISMATCH });
        }

        saved = await insertWithinQuota(id, request.user.id, size, sha256);
      } catch (error) {
        await unlink(part).catch(() => {});

        if (isPgError(error, PG_UNIQUE_VIOLATION)) {
          return reply.status(409).send({ error: ID_TAKEN });
        }

        throw error;
      }

      if (!saved) {
        await unlink(part).catch(() => {});
        return reply.status(429).send({ error: OVER_QUOTA });
      }

      try {
        await attachmentStore().put(id, part, size, sha256);
      } catch (error) {
        await db.query("DELETE FROM attachments WHERE id = $1", [id]).catch(() => {});
        await unlink(part).catch(() => {});
        throw error;
      }

      return reply.status(201).send({ id, size, sha256: sha256.toString("hex") });
    },
  );

  // COPY an attachment the user can read under a new id, to forward it
  // without uploading it again (its key stays the same).
  server.post<{ Params: { id: string }; Body: { id: string } }>(
    "/api/attachments/:id/copy",
    {
      preHandler: authenticate,
      config: uploadRateLimit,
      schema: {
        params: idParams,
        body: {
          type: "object",
          required: ["id"],
          properties: { id: { type: "string", format: "uuid" } },
        },
      },
    },
    async (request, reply) => {
      const source = request.params.id;
      const target = request.body.id;

      const readable = await db.query(CAN_READ, [source, request.user.id]);
      const exists = readable.rows.length > 0 && (await attachmentStore().exists(source));

      if (readable.rows.length === 0 || !exists) {
        return reply.status(404).send({ error: NOT_FOUND });
      }

      const size = readable.rows[0].size as number;
      // The same bytes, so the same hash (none for older files).
      const sha256 = readable.rows[0].sha256 as Buffer | null;

      if (!(await hasRoomFor(size))) {
        return reply.status(507).send({ error: "The server is out of space, try later" });
      }

      try {
        // Copies count towards the quota too: each is a file on disk.
        if (!(await insertWithinQuota(target, request.user.id, size, sha256))) {
          return reply.status(429).send({ error: OVER_QUOTA });
        }
      } catch (error) {
        if (isPgError(error, PG_UNIQUE_VIOLATION)) {
          return reply.status(409).send({ error: ID_TAKEN });
        }

        throw error;
      }

      try {
        await attachmentStore().copy(source, target);
      } catch (error) {
        await db.query("DELETE FROM attachments WHERE id = $1", [target]).catch(() => {});
        throw error;
      }

      return reply.status(201).send({ id: target, size, ...(sha256 ? { sha256: sha256.toString("hex") } : {}) });
    },
  );

  // DOWNLOAD an encrypted file.
  server.get<{ Params: { id: string } }>(
    "/api/attachments/:id",
    {
      preHandler: authenticate,
      config: downloadRateLimit,
      schema: { params: idParams },
    },
    async (request, reply) => {
      const { id } = request.params;
      const readable = await db.query(CAN_READ, [id, request.user.id]);
      const file = readable.rows.length > 0 ? await attachmentStore().get(id) : null;

      if (!file) {
        return reply.status(404).send({ error: NOT_FOUND });
      }

      // An id always has the same content; only for this user's cache.
      return sendFile(reply, file, readable.rows[0], "private, max-age=31536000, immutable");
    },
  );

  // A LINK to download a file the user can read, for a few minutes,
  // without the session (blob-links.ts).
  server.get<{ Params: { id: string } }>(
    "/api/attachments/:id/link",
    {
      preHandler: authenticate,
      config: downloadRateLimit,
      schema: { params: idParams },
    },
    async (request, reply) => {
      const { id } = request.params;
      const readable = await db.query(CAN_READ, [id, request.user.id]);

      if (readable.rows.length === 0) {
        return reply.status(404).send({ error: NOT_FOUND });
      }

      // With Ostrich Nest on (nests.ts), links to nests that hold a copy
      // too; the app checks the file's hash and falls back to this link.
      const mirrors = await mirrorsFor(readable.rows[0].sha256);

      return reply
        .header("Cache-Control", "no-store")
        .send({ ...(await makeLink(id)), ...(mirrors.length > 0 ? { mirrors } : {}) });
    },
  );

  // The public key that signs links, for whoever checks them (nests, later).
  server.get("/api/blobs/key", async (_request, reply) =>
    reply
      .header("Cache-Control", "public, max-age=3600")
      .send({ alg: "Ed25519", key: (await linkKey()).raw.toString("base64") }),
  );

  // DOWNLOAD through a signed link: no session, the link is the permission.
  server.get<{ Params: { id: string }; Querystring: { e: number; s: string } }>(
    "/api/blobs/:id",
    {
      config: downloadRateLimit,
      schema: {
        params: idParams,
        querystring: {
          type: "object",
          required: ["e", "s"],
          properties: { e: { type: "integer" }, s: { type: "string", maxLength: 128 } },
        },
      },
    },
    async (request, reply) => {
      const { id } = request.params;
      const { e: expires, s: signature } = request.query;

      if (!checkLink((await linkKey()).publicKey, id, expires, signature)) {
        return reply.status(403).send({ error: "This download link is not valid or has expired" });
      }

      const row = (await db.query("SELECT size, sha256 FROM attachments WHERE id = $1", [id])).rows[0];
      const file = row ? await attachmentStore().get(id) : null;

      if (!file) {
        return reply.status(404).send({ error: NOT_FOUND });
      }

      // The link changes every time; nothing to keep it for.
      return sendFile(reply.header("Referrer-Policy", "no-referrer"), file, row, "private, no-store");
    },
  );
}

// The headers of an encrypted file, and the file.
function sendFile(
  reply: FastifyReply,
  file: Readable,
  row: { size: number; sha256: Buffer | null },
  cacheControl: string,
) {
  reply
    .header("Content-Type", "application/octet-stream")
    .header("Cache-Control", cacheControl)
    .header("Content-Length", String(row.size))
    .header("X-Content-Type-Options", "nosniff");

  if (row.sha256) {
    reply.header("X-Content-SHA256", row.sha256.toString("hex"));
  }

  // Next to what nests say they served: the share they carry.
  metrics.attachmentBytes += row.size;

  return reply.send(file);
}
