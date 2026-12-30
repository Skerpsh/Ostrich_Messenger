import { createReadStream } from "node:fs";
import { copyFile, rename, stat, unlink } from "node:fs/promises";
import path from "node:path";
import { Readable } from "node:stream";
import {
  CopyObjectCommand,
  DeleteObjectCommand,
  GetObjectCommand,
  HeadObjectCommand,
  ListObjectsV2Command,
  PutObjectCommand,
  S3Client,
} from "@aws-sdk/client-s3";

// Where encrypted files are kept: the server's disk (ATTACHMENTS_DIR, the
// default) or S3-compatible object storage, when S3_BUCKET is set. Either
// way a file is written to the disk first (to count and hash it), so a
// file is never seen half written.
//
// With object storage on, files still on the disk (uploaded before it was
// turned on and not moved yet, see move-to-s3.ts) are read from the disk:
// turning it on needs no migration first, and turning it off again only
// loses access to the files uploaded meanwhile.

export type BlobStore = {
  // Takes over a complete file written at `file` (moved or uploaded, then
  // gone from there).
  put(id: string, file: string, size: number, sha256: Buffer): Promise<void>;
  // The file, or null if it is in neither place.
  get(id: string): Promise<Readable | null>;
  exists(id: string): Promise<boolean>;
  copy(from: string, to: string): Promise<void>;
  remove(id: string): Promise<void>;
  // Files of the store without a row: ids of those older than `before`, in
  // batches (object storage only; the disk is scanned in attachments.ts).
  listOlder?(before: Date): AsyncGenerator<string[]>;
};

const exists = (file: string) => stat(file).then(() => true, () => false);

export function diskStore(dir: string, pathOf: (id: string) => string, partSuffix: string): BlobStore {
  return {
    async put(id, file) {
      await rename(file, pathOf(id));
    },

    async get(id) {
      const file = pathOf(id);
      return (await exists(file)) ? createReadStream(file) : null;
    },

    exists: (id) => exists(pathOf(id)),

    async copy(from, to) {
      const part = path.join(dir, `${to.toLowerCase()}${partSuffix}`);

      try {
        await copyFile(pathOf(from), part);
        await rename(part, pathOf(to));
      } catch (error) {
        await unlink(part).catch(() => {});
        throw error;
      }
    },

    async remove(id) {
      await unlink(pathOf(id)).catch(() => {});
    },
  };
}

export type S3Settings = {
  bucket: string;
  endpoint?: string;
  region: string;
  accessKeyId?: string;
  secretAccessKey?: string;
  // MinIO and some others need bucket names in the path, not the host.
  forcePathStyle: boolean;
  // Put before each file's id, e.g. "attachments/".
  prefix: string;
};

// The object storage settings from the environment, or null (the disk).
export function s3SettingsFromEnv(env = process.env): S3Settings | null {
  if (!env.S3_BUCKET) {
    return null;
  }

  return {
    bucket: env.S3_BUCKET,
    endpoint: env.S3_ENDPOINT || undefined,
    region: env.S3_REGION || "auto",
    accessKeyId: env.S3_ACCESS_KEY_ID || undefined,
    secretAccessKey: env.S3_SECRET_ACCESS_KEY || undefined,
    forcePathStyle: env.S3_FORCE_PATH_STYLE === "true",
    prefix: env.S3_PREFIX ?? "attachments/",
  };
}

export function s3Client(settings: S3Settings) {
  return new S3Client({
    region: settings.region,
    endpoint: settings.endpoint,
    forcePathStyle: settings.forcePathStyle,
    credentials:
      settings.accessKeyId && settings.secretAccessKey
        ? { accessKeyId: settings.accessKeyId, secretAccessKey: settings.secretAccessKey }
        : undefined,
    // Only what is needed: some S3-compatible services refuse the newer
    // default checksums.
    requestChecksumCalculation: "WHEN_REQUIRED",
    responseChecksumValidation: "WHEN_REQUIRED",
  });
}

const notFound = (error: unknown) => {
  const e = error as { name?: string; $metadata?: { httpStatusCode?: number } };
  return e?.name === "NoSuchKey" || e?.name === "NotFound" || e?.$metadata?.httpStatusCode === 404;
};

// Uploads a file of the disk under `id` (also used by move-to-s3.ts).
export async function uploadToS3(client: S3Client, settings: S3Settings, id: string, file: string, size: number, sha256: Buffer) {
  await client.send(
    new PutObjectCommand({
      Bucket: settings.bucket,
      Key: settings.prefix + id.toLowerCase(),
      Body: createReadStream(file),
      ContentLength: size,
      ContentType: "application/octet-stream",
      // Checked by the storage as it arrives.
      ChecksumSHA256: sha256.toString("base64"),
    }),
  );
}

export function s3Store(settings: S3Settings, disk: BlobStore, client = s3Client(settings)): BlobStore {
  const key = (id: string) => settings.prefix + id.toLowerCase();
  const { bucket } = settings;

  const inBucket = async (id: string) => {
    try {
      await client.send(new HeadObjectCommand({ Bucket: bucket, Key: key(id) }));
      return true;
    } catch (error) {
      if (notFound(error)) {
        return false;
      }

      throw error;
    }
  };

  return {
    async put(id, file, size, sha256) {
      try {
        await uploadToS3(client, settings, id, file, size, sha256);
      } finally {
        await unlink(file).catch(() => {});
      }
    },

    async get(id) {
      try {
        const answer = await client.send(new GetObjectCommand({ Bucket: bucket, Key: key(id) }));
        return answer.Body as Readable;
      } catch (error) {
        if (!notFound(error)) {
          throw error;
        }
      }

      return disk.get(id);
    },

    async exists(id) {
      return (await inBucket(id)) || disk.exists(id);
    },

    async copy(from, to) {
      if (await inBucket(from)) {
        await client.send(
          new CopyObjectCommand({ Bucket: bucket, CopySource: `${bucket}/${key(from)}`, Key: key(to) }),
        );
        return;
      }

      // Not moved yet: the copy stays on the disk too.
      await disk.copy(from, to);
    },

    async remove(id) {
      await client.send(new DeleteObjectCommand({ Bucket: bucket, Key: key(id) }));
      await disk.remove(id);
    },

    async *listOlder(before) {
      let token: string | undefined;

      do {
        const page = await client.send(
          new ListObjectsV2Command({ Bucket: bucket, Prefix: settings.prefix, ContinuationToken: token, MaxKeys: 1000 }),
        );

        yield (page.Contents ?? [])
          .filter((item) => item.Key && item.LastModified && item.LastModified < before)
          .map((item) => item.Key!.slice(settings.prefix.length));

        token = page.IsTruncated ? page.NextContinuationToken : undefined;
      } while (token);
    },
  };
}
