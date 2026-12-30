import assert from "node:assert/strict";
import crypto from "node:crypto";
import { mkdtemp, readdir, rm, utimes, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { Readable } from "node:stream";
import { after, before, test } from "node:test";
import { CreateBucketCommand, HeadObjectCommand, PutObjectCommand } from "@aws-sdk/client-s3";
import Fastify from "fastify";
import {
  ATTACHMENTS_DIR,
  attachmentPath,
  cleanupAttachments,
  ensureAttachmentsDir,
  useAttachmentStore,
} from "../src/attachments.js";
import { db } from "../src/database.js";
import { moveToS3 } from "../src/move-to-s3.js";
import { createSession } from "../src/routes/auth.js";
import attachmentsRoutes from "../src/routes/attachments.js";
import { BlobStore, diskStore, S3Settings, s3Client, s3SettingsFromEnv, s3Store } from "../src/storage.js";

// Object storage against an S3-compatible server: only with S3_TEST=1 and
// S3_TEST_ENDPOINT (CI runs moto; MinIO works too). The tests that go
// through the routes need the database as well (DB_TEST=1).
const withS3 = { skip: (process.env.S3_TEST !== "1" || !process.env.S3_TEST_ENDPOINT) && "S3_TEST=1 not set" };
const withS3AndDb = { skip: withS3.skip || (process.env.DB_TEST !== "1" && "DB_TEST=1 not set") };

const settings: S3Settings = {
  bucket: `ostrich-test-${crypto.randomBytes(4).toString("hex")}`,
  endpoint: process.env.S3_TEST_ENDPOINT,
  region: "us-east-1",
  accessKeyId: process.env.S3_TEST_ACCESS_KEY_ID || "test",
  secretAccessKey: process.env.S3_TEST_SECRET_ACCESS_KEY || "test",
  forcePathStyle: true,
  prefix: "attachments/",
};

const client = s3Client(settings);
let dir: string;
let disk: BlobStore;
let store: BlobStore;
const users: string[] = [];

const read = async (stream: Readable | null) => {
  assert.ok(stream);
  const chunks: Buffer[] = [];

  for await (const chunk of stream) {
    chunks.push(chunk as Buffer);
  }

  return Buffer.concat(chunks);
};

const sha = (data: Buffer) => crypto.createHash("sha256").update(data).digest();

const inBucket = (id: string) =>
  client.send(new HeadObjectCommand({ Bucket: settings.bucket, Key: settings.prefix + id })).then(
    () => true,
    () => false,
  );

// A file written to the disk, as an upload is before the store takes it.
async function part(data: Buffer) {
  const file = path.join(dir, `${crypto.randomUUID()}.part`);
  await writeFile(file, data);
  return file;
}

before(async () => {
  if (withS3.skip) {
    return;
  }

  await client.send(new CreateBucketCommand({ Bucket: settings.bucket }));
  dir = await mkdtemp(path.join(tmpdir(), "ostrich-storage-"));
  disk = diskStore(dir, (id) => path.join(dir, id.toLowerCase()), ".part");
  store = s3Store(settings, disk, client);
});

after(async () => {
  if (withS3.skip) {
    return;
  }

  useAttachmentStore(null);
  await rm(dir, { recursive: true, force: true });

  if (!withS3AndDb.skip) {
    await db.query("DELETE FROM users WHERE id = ANY($1::uuid[])", [users]);
    await db.end();
  }
});

test("object storage settings: off unless S3_BUCKET is set", () => {
  assert.equal(s3SettingsFromEnv({}), null);
  assert.deepEqual(s3SettingsFromEnv({ S3_BUCKET: "b", S3_ENDPOINT: "https://s3.example", S3_FORCE_PATH_STYLE: "true" }), {
    bucket: "b",
    endpoint: "https://s3.example",
    region: "auto",
    accessKeyId: undefined,
    secretAccessKey: undefined,
    forcePathStyle: true,
    prefix: "attachments/",
  });
});

test("object storage: put, get, copy, remove", withS3, async () => {
  const id = crypto.randomUUID();
  const data = crypto.randomBytes(3000);

  assert.equal(await store.exists(id), false);
  assert.equal(await store.get(id), null);

  await store.put(id, await part(data), data.length, sha(data));
  assert.ok(await inBucket(id));
  assert.deepEqual(await read(await store.get(id)), data);
  // Nothing is left on the disk.
  assert.deepEqual(await readdir(dir), []);

  const copy = crypto.randomUUID();
  await store.copy(id, copy);
  assert.deepEqual(await read(await store.get(copy)), data);

  await store.remove(id);
  assert.equal(await store.exists(id), false);
  assert.ok(await store.exists(copy));
  await store.remove(copy);
});

test("object storage: files not moved yet are read and copied from the disk", withS3, async () => {
  const id = crypto.randomUUID();
  const data = crypto.randomBytes(200);
  await writeFile(path.join(dir, id), data);

  assert.ok(await store.exists(id));
  assert.deepEqual(await read(await store.get(id)), data);

  const copy = crypto.randomUUID();
  await store.copy(id, copy);
  assert.deepEqual(await read(await store.get(copy)), data);

  await store.remove(id);
  await store.remove(copy);
  assert.deepEqual(await readdir(dir), []);
});

test("object storage: listing finds only older files", withS3, async () => {
  const id = crypto.randomUUID();
  await client.send(new PutObjectCommand({ Bucket: settings.bucket, Key: settings.prefix + id, Body: "x" }));

  const ids = async (date: Date) => {
    const all: string[] = [];

    for await (const batch of store.listOlder!(date)) {
      all.push(...batch);
    }

    return all;
  };

  assert.ok((await ids(new Date(Date.now() + 60_000))).includes(id));
  assert.ok(!(await ids(new Date(Date.now() - 60_000))).includes(id));
  await store.remove(id);
});

test("object storage through the routes: upload, link, copy, and cleanup of files without a row", withS3AndDb, async () => {
  await ensureAttachmentsDir();
  useAttachmentStore(store);

  const result = await db.query(
    "INSERT INTO users (username, password_hash) VALUES ($1, 'x') RETURNING id",
    [`t${crypto.randomBytes(6).toString("hex")}`],
  );
  const owner = result.rows[0].id as string;
  users.push(owner);

  const server = Fastify();
  await server.register(attachmentsRoutes);
  const headers = { authorization: `Bearer ${await createSession(owner, "test")}` };

  try {
    const id = crypto.randomUUID();
    const data = crypto.randomBytes(1200);
    const uploaded = await server.inject({
      method: "PUT",
      url: `/api/attachments/${id}`,
      headers: { ...headers, "content-type": "application/octet-stream", "x-content-sha256": sha(data).toString("hex") },
      payload: data,
    });
    assert.equal(uploaded.statusCode, 201, uploaded.body);
    assert.ok(await inBucket(id));

    const link = await server.inject({ url: `/api/attachments/${id}/link`, headers });
    const file = await server.inject({ url: link.json().url });
    assert.equal(file.statusCode, 200, file.body);
    assert.deepEqual(file.rawPayload, data);

    const copy = crypto.randomUUID();
    const copied = await server.inject({
      method: "POST",
      url: `/api/attachments/${id}/copy`,
      headers,
      payload: { id: copy },
    });
    assert.equal(copied.statusCode, 201, copied.body);
    assert.ok(await inBucket(copy));

    // The copy's row goes (its message was deleted): its file goes with
    // the next cleanup, the original stays.
    await db.query("DELETE FROM attachments WHERE id = $1", [copy]);
    // Only files older than an hour are touched; this one is made to look it.
    const orphanCheck = s3Store(settings, disk, client);
    const listOlder = orphanCheck.listOlder!;
    useAttachmentStore({ ...orphanCheck, listOlder: () => listOlder(new Date(Date.now() + 60_000)) });
    await cleanupAttachments();
    assert.equal(await inBucket(copy), false);
    assert.ok(await inBucket(id));
  } finally {
    useAttachmentStore(store);
    await server.close();
  }
});

test("moving files from the disk to object storage", withS3AndDb, async () => {
  const result = await db.query(
    "INSERT INTO users (username, password_hash) VALUES ($1, 'x') RETURNING id",
    [`t${crypto.randomBytes(6).toString("hex")}`],
  );
  const owner = result.rows[0].id as string;
  users.push(owner);
  await ensureAttachmentsDir();

  // An older file (no hash), a newer one, one the database does not know,
  // and one that is not the file its row describes.
  const files = Array.from({ length: 4 }, () => ({ id: crypto.randomUUID(), data: crypto.randomBytes(300) }));
  const [old, recent, unknown, changed] = files;

  for (const { id, data } of files) {
    await writeFile(attachmentPath(id), data);
    // Old enough that the cleanup of other tests could take it, were it
    // without a row: not before this test is done.
    await utimes(attachmentPath(id), new Date(), new Date());
  }

  await db.query("INSERT INTO attachments (id, uploader_id, size) VALUES ($1, $2, 300)", [old.id, owner]);
  await db.query("INSERT INTO attachments (id, uploader_id, size, sha256) VALUES ($1, $2, 300, $3)", [
    recent.id,
    owner,
    sha(recent.data),
  ]);
  await db.query("INSERT INTO attachments (id, uploader_id, size, sha256) VALUES ($1, $2, 300, $3)", [
    changed.id,
    owner,
    sha(Buffer.from("something else")),
  ]);

  const previous = process.env.S3_BUCKET;
  Object.assign(process.env, {
    S3_BUCKET: settings.bucket,
    S3_ENDPOINT: settings.endpoint,
    S3_REGION: settings.region,
    S3_ACCESS_KEY_ID: settings.accessKeyId,
    S3_SECRET_ACCESS_KEY: settings.secretAccessKey,
    S3_FORCE_PATH_STYLE: "true",
  });

  try {
    const quiet = () => {};
    const first = await moveToS3({ log: quiet });
    assert.ok(first.copied >= 2);
    assert.ok(await inBucket(old.id));
    assert.ok(await inBucket(recent.id));
    assert.equal(await inBucket(unknown.id), false);
    assert.equal(await inBucket(changed.id), false);

    // The older file's hash is filled in.
    const hash = await db.query("SELECT sha256 FROM attachments WHERE id = $1", [old.id]);
    assert.deepEqual(hash.rows[0].sha256, sha(old.data));

    // Again, removing from the disk what the storage has.
    const second = await moveToS3({ deleteLocal: true, log: quiet });
    assert.equal(second.copied, 0);
    const left = new Set(await readdir(ATTACHMENTS_DIR));
    assert.ok(!left.has(old.id) && !left.has(recent.id));
    assert.ok(left.has(unknown.id) && left.has(changed.id));
  } finally {
    if (previous === undefined) {
      delete process.env.S3_BUCKET;
    } else {
      process.env.S3_BUCKET = previous;
    }

    for (const { id } of files) {
      await rm(attachmentPath(id), { force: true });
      await store.remove(id);
    }
  }
});
