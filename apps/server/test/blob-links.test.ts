import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { checkLink, LINK_TTL_SECONDS, linkKeyFromPublic, linkKeyFromSeed, signLink } from "../src/blob-links.js";

// The shared vector, which nests (and anything else that checks links with
// the public key alone) are tested against too.
const v = JSON.parse(
  readFileSync(path.join(__dirname, "../../../shared/test-vectors/blob-links.json"), "utf8"),
);

const key = linkKeyFromSeed(Buffer.from(v.seed, "base64"));
const publicKey = linkKeyFromPublic(Buffer.from(v.public_key, "base64"));
const before = v.expires - 60;

test("download links: the shared vector", () => {
  assert.equal(key.raw.toString("base64"), v.public_key);
  assert.equal(signLink(key, v.id, v.expires), v.signature);
  assert.equal(`/api/blobs/${v.id}?e=${v.expires}&s=${v.signature}`, v.path);
  assert.ok(checkLink(publicKey, v.id, v.expires, v.signature, before));
  // Ids are compared in lowercase, as the database does.
  assert.ok(checkLink(publicKey, v.id.toUpperCase(), v.expires, v.signature, before));
});

test("download links: another file, a later time or another key do not pass", () => {
  assert.ok(!checkLink(publicKey, "6f2b4ad0-8a3e-4c51-9d7b-1e2f3a4b5c6e", v.expires, v.signature, before));
  assert.ok(!checkLink(publicKey, v.id, v.expires + 1, v.signature, before));

  const other = linkKeyFromSeed(Buffer.alloc(32, 7));
  assert.ok(!checkLink(other.publicKey, v.id, v.expires, v.signature, before));
  assert.ok(!checkLink(publicKey, v.id, v.expires, signLink(other, v.id, v.expires), before));

  const flipped = (v.signature[0] === "A" ? "B" : "A") + v.signature.slice(1);
  assert.ok(!checkLink(publicKey, v.id, v.expires, flipped, before));
  assert.ok(!checkLink(publicKey, v.id, v.expires, "", before));
  assert.ok(!checkLink(publicKey, v.id, v.expires, `${v.signature}==`, before));
});

test("download links: expired, or lasting longer than links are made for", () => {
  assert.ok(checkLink(publicKey, v.id, v.expires, v.signature, v.expires));
  assert.ok(!checkLink(publicKey, v.id, v.expires, v.signature, v.expires + 1));

  const far = v.expires - 2 * LINK_TTL_SECONDS - 1;
  assert.ok(!checkLink(publicKey, v.id, v.expires, v.signature, far));
  assert.ok(!checkLink(publicKey, v.id, Number.NaN, v.signature, before));
});
