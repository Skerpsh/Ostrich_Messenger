import { createReadStream } from "node:fs";
import { readdir, stat, unlink } from "node:fs/promises";
import crypto from "node:crypto";
import path from "node:path";
import { HeadObjectCommand } from "@aws-sdk/client-s3";
import { ATTACHMENTS_DIR } from "./attachments.js";
import { db } from "./database.js";
import { s3Client, s3SettingsFromEnv, uploadToS3 } from "./storage.js";

// Copies the encrypted files on the disk (ATTACHMENTS_DIR) to the object
// storage set in S3_* (storage.ts):
//
//   npm run attachments:to-s3            copy; the disk keeps every file
//   npm run attachments:to-s3 -- --delete-local
//                                        and remove each file from the disk
//                                        once the storage has it, checked
//
// Safe to stop and run again: files the storage already has are skipped.
// Files without a row are left alone (the server's cleanup removes them).
// Each file is hashed on the way; the hash goes to the database where it was
// missing (files uploaded before migration 016), and must match where it
// was not. The server keeps serving from the disk what is not moved yet.

const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

async function sha256Of(file: string) {
  const hash = crypto.createHash("sha256");

  for await (const chunk of createReadStream(file)) {
    hash.update(chunk as Buffer);
  }

  return hash.digest();
}

export async function moveToS3({ deleteLocal = false, log = console.log } = {}) {
  const settings = s3SettingsFromEnv();

  if (!settings) {
    throw new Error("S3_BUCKET is not set: nothing to move the files to");
  }

  const client = s3Client(settings);
  const counts = { copied: 0, present: 0, removed: 0, unknown: 0, mismatched: 0 };
  const names = (await readdir(ATTACHMENTS_DIR)).filter((name) => UUID_RE.test(name));

  log(`${names.length} files on the disk in ${ATTACHMENTS_DIR}`);

  for (const id of names) {
    const file = path.join(ATTACHMENTS_DIR, id);
    const row = (await db.query("SELECT size, sha256 FROM attachments WHERE id = $1", [id])).rows[0];

    if (!row) {
      counts.unknown += 1;
      continue;
    }

    const size = (await stat(file)).size;
    const sha256 = await sha256Of(file);

    if (size !== row.size || (row.sha256 && !sha256.equals(row.sha256))) {
      counts.mismatched += 1;
      log(`skipped ${id}: it is not the file the database knows (size or hash)`);
      continue;
    }

    if (!row.sha256) {
      await db.query("UPDATE attachments SET sha256 = $2 WHERE id = $1 AND sha256 IS NULL", [id, sha256]);
    }

    const present = await client
      .send(new HeadObjectCommand({ Bucket: settings.bucket, Key: settings.prefix + id }))
      .then((head) => head.ContentLength === size, () => false);

    if (present) {
      counts.present += 1;
    } else {
      await uploadToS3(client, settings, id, file, size, sha256);
      counts.copied += 1;
    }

    if (deleteLocal) {
      await unlink(file);
      counts.removed += 1;
    }

    if ((counts.copied + counts.present) % 500 === 0) {
      log(`… ${counts.copied + counts.present} of ${names.length}`);
    }
  }

  log(
    `copied ${counts.copied}, already there ${counts.present}, removed from the disk ${counts.removed}, ` +
      `without a row ${counts.unknown}, not matching ${counts.mismatched}`,
  );

  return counts;
}

if (require.main === module) {
  moveToS3({ deleteLocal: process.argv.includes("--delete-local") })
    .then(() => db.end())
    .catch(async (error) => {
      console.error(error instanceof Error ? error.message : error);
      await db.end().catch(() => {});
      process.exit(1);
    });
}
