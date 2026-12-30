import assert from "node:assert/strict";
import crypto from "node:crypto";
import { readFileSync } from "node:fs";
import { unlink } from "node:fs/promises";
import path from "node:path";
import { after, test } from "node:test";
import Fastify from "fastify";
import { attachmentPath, ensureAttachmentsDir } from "../src/attachments.js";
import { linkKeyFromPublic, linkKeyFromSeed } from "../src/blob-links.js";
import { db } from "../src/database.js";
import {
  checkMessage,
  isPrivateAddress,
  nestLinkMessage,
  nestOrigin,
  nestSettingsFromEnv,
  parseNestAuth,
  requestMessage,
  signNestLink,
  useNestSettings,
  useReachabilityCheck,
  verifyRequest,
} from "../src/nests.js";
import { createSession } from "../src/routes/auth.js";
import attachmentsRoutes from "../src/routes/attachments.js";
import nestsRoutes from "../src/routes/nests.js";

// The shared vectors, which the nest (Ostrich_Nest) is tested against too.
const v = JSON.parse(readFileSync(path.join(__dirname, "../../../shared/test-vectors/nests.json"), "utf8"));

test("nests: the shared vectors", () => {
  const server = linkKeyFromSeed(Buffer.from(v.server_seed, "base64"));
  const nest = linkKeyFromSeed(Buffer.from(v.nest_seed, "base64"));

  assert.equal(server.raw.toString("base64"), v.server_public_key);
  assert.equal(nest.raw.toString("base64"), v.nest_public_key);
  assert.equal(nestLinkMessage(v.sha256, v.expires).toString("hex"), v.link_message_hex);
  assert.equal(signNestLink(server, v.sha256, v.expires), v.link_signature);

  const body = Buffer.from(v.request_body);
  assert.equal(requestMessage(v.request_method, v.request_path, v.request_time, body).toString("hex"), v.request_message_hex);

  const auth = parseNestAuth(v.request_authorization)!;
  assert.equal(auth.id, v.nest_id);
  assert.ok(verifyRequest(nest.raw, auth, "POST", v.request_path, body, v.request_time + 30));
  // Too old, another body, another path.
  assert.ok(!verifyRequest(nest.raw, auth, "POST", v.request_path, body, v.request_time + 600));
  assert.ok(!verifyRequest(nest.raw, auth, "POST", v.request_path, Buffer.from("{}"), v.request_time));
  assert.ok(!verifyRequest(nest.raw, auth, "POST", "/api/nests/leave", body, v.request_time));

  assert.ok(
    crypto.verify(
      null,
      checkMessage(v.check_challenge),
      linkKeyFromPublic(nest.raw),
      Buffer.from(v.check_signature, "base64url"),
    ),
  );
});

test("nests: addresses", () => {
  assert.deepEqual(nestOrigin("https://nest.example.org", false), { origin: "https://nest.example.org" });
  assert.deepEqual(nestOrigin("https://nest.example.org:8443/", false), { origin: "https://nest.example.org:8443" });
  assert.ok("error" in nestOrigin("http://nest.example.org", false));
  assert.deepEqual(nestOrigin("http://127.0.0.1:8080", true), { origin: "http://127.0.0.1:8080" });
  assert.ok("error" in nestOrigin("https://nest.example.org/path", false));
  assert.ok("error" in nestOrigin("https://user@nest.example.org", false));
  assert.ok("error" in nestOrigin("https://nest.example.org/?a=1", false));
  assert.ok("error" in nestOrigin("not a url", false));

  for (const address of ["127.0.0.1", "10.1.2.3", "192.168.1.1", "172.20.0.1", "169.254.169.254", "::1", "fd00::1", "::ffff:10.0.0.1", "nope"]) {
    assert.ok(isPrivateAddress(address), address);
  }

  for (const address of ["1.1.1.1", "203.0.114.7", "2a01:4f8::1"]) {
    assert.ok(!isPrivateAddress(address), address);
  }
});

test("nests: off unless NESTS=on", () => {
  assert.equal(nestSettingsFromEnv({}).enabled, false);
  assert.equal(nestSettingsFromEnv({ NESTS: "on" }).enabled, true);
  assert.equal(nestSettingsFromEnv({ NESTS: "on" }).copies, 2);
});

// --- Against PostgreSQL (DB_TEST=1) --------------------------------------

const options = { skip: process.env.DB_TEST !== "1" && "DB_TEST=1 not set" };
const users: string[] = [];
const chats: string[] = [];
const files: string[] = [];
const nestKeys: Buffer[] = [];

after(async () => {
  useNestSettings(null);
  useReachabilityCheck(null);

  if (options.skip) {
    return;
  }

  await db.query("DELETE FROM nests WHERE public_key = ANY($1::bytea[])", [nestKeys]);
  await db.query("DELETE FROM chats WHERE id = ANY($1::uuid[])", [chats]);
  await db.query("DELETE FROM users WHERE id = ANY($1::uuid[])", [users]);

  for (const id of files) {
    await unlink(attachmentPath(id)).catch(() => {});
  }
});

// A nest's key, and requests signed with it.
function nestClient(server: ReturnType<typeof Fastify>) {
  const seed = crypto.randomBytes(32);
  const key = linkKeyFromSeed(seed);
  nestKeys.push(key.raw);
  let id = "new";

  const send = async (url: string, body: unknown, headers: Record<string, string> = {}) => {
    const payload = Buffer.from(JSON.stringify(body));
    const time = Math.floor(Date.now() / 1000);
    const signature = crypto.sign(null, requestMessage("POST", url, time, payload), key.privateKey).toString("base64url");

    return server.inject({
      method: "POST",
      url,
      payload,
      headers: { "content-type": "application/json", authorization: `Nest ${id}.${time}.${signature}`, ...headers },
    });
  };

  return {
    key,
    send,
    setId: (value: string) => {
      id = value;
    },
  };
}

test("nests: register, get work, serve through apps, drop deleted files", options, async () => {
  useNestSettings({ enabled: true, copies: 1, maxAgeDays: 30, allowPrivate: true, joinToken: "invite" });
  let reachable = true;
  useReachabilityCheck(async () => reachable);
  await ensureAttachmentsDir();

  const server = Fastify();
  await server.register(attachmentsRoutes);
  await server.register(nestsRoutes);

  try {
    const owner = (
      await db.query("INSERT INTO users (username, password_hash) VALUES ($1, 'x') RETURNING id", [
        `t${crypto.randomBytes(6).toString("hex")}`,
      ])
    ).rows[0].id as string;
    users.push(owner);
    const chat = (await db.query("INSERT INTO chats (type) VALUES ('direct') RETURNING id")).rows[0].id as string;
    chats.push(chat);
    await db.query("INSERT INTO chat_members (chat_id, user_id) VALUES ($1, $2)", [chat, owner]);
    const session = { authorization: `Bearer ${await createSession(owner, "test")}` };

    assert.deepEqual((await server.inject({ url: "/api/nests/info" })).json(), { enabled: true, protocol: 1 });

    // Two files in the chat, and one upload never sent.
    const upload = async (sent: boolean) => {
      const id = crypto.randomUUID();
      files.push(id);
      const sealed = crypto.randomBytes(300 + Math.floor(Math.random() * 300));
      const response = await server.inject({
        method: "PUT",
        url: `/api/attachments/${id}`,
        headers: { ...session, "content-type": "application/octet-stream" },
        payload: sealed,
      });
      assert.equal(response.statusCode, 201, response.body);

      if (sent) {
        await db.query("UPDATE attachments SET chat_id = $2 WHERE id = $1", [id, chat]);
      }

      return { id, sealed, hash: crypto.createHash("sha256").update(sealed).digest("hex") };
    };

    const first = await upload(true);
    const second = await upload(true);
    const unsent = await upload(false);

    const nest = nestClient(server);
    const register = (headers: Record<string, string>) =>
      nest.send(
        "/api/nests/register",
        { public_key: nest.key.raw.toString("base64"), url: "http://127.0.0.1:9", capacity_bytes: 1_000_000, version: "test" },
        headers,
      );

    // Only with the invitation, and signed with the key it registers.
    assert.equal((await register({})).statusCode, 403);
    const registered = await register({ "x-nest-join": "invite" });
    assert.equal(registered.statusCode, 201, registered.body);
    const nestId = registered.json().nest_id as string;
    nest.setId(nestId);

    // Not reachable: no work.
    reachable = false;
    const beat = { capacity_bytes: 1_000_000, used_bytes: 0, served_bytes: 0, served_count: 0 };
    const lost = await nest.send("/api/nests/heartbeat", { ...beat, inventory: [] });
    assert.equal(lost.statusCode, 200, lost.body);
    assert.equal(lost.json().state, "unreachable");
    assert.deepEqual(lost.json().fetch, []);

    reachable = true;
    const work = (await nest.send("/api/nests/heartbeat", beat)).json();
    assert.equal(work.state, "active");
    const given = new Map<string, { size: number; url: string }>(work.fetch.map((f: any) => [f.sha256, f]));
    assert.ok(given.has(first.hash) && given.has(second.hash));
    assert.ok(!given.has(unsent.hash), "an upload never sent is not given");

    // The links fetch the files from this server.
    const fetched = await server.inject({ url: given.get(first.hash)!.url });
    assert.equal(fetched.statusCode, 200);
    assert.deepEqual(fetched.rawPayload, first.sealed);

    // Given once (copies: 1): not again.
    const again = (await nest.send("/api/nests/heartbeat", beat)).json();
    assert.ok(!again.fetch.some((f: any) => f.sha256 === first.hash));

    // Until it stores it, apps are offered no nest.
    const link = async (id: string) =>
      (await server.inject({ url: `/api/attachments/${id}/link`, headers: session })).json();
    assert.equal((await link(first.id)).mirrors, undefined);

    const stored = await nest.send("/api/nests/heartbeat", {
      ...beat,
      used_bytes: first.sealed.length,
      served_bytes: 1234,
      served_count: 2,
      stored: [first.hash],
      failed: [second.hash],
    });
    assert.equal(stored.statusCode, 200);

    const offered = await link(first.id);
    assert.equal(offered.mirrors.length, 1);
    assert.equal(offered.mirrors[0].nest, nestId);
    const mirror = new URL(offered.mirrors[0].url);
    assert.equal(mirror.origin, "http://127.0.0.1:9");
    assert.equal(mirror.pathname, `/b/${first.hash}`);
    const serverKey = (await server.inject({ url: "/api/blobs/key" })).json().key;
    assert.ok(
      crypto.verify(
        null,
        nestLinkMessage(first.hash, Number(mirror.searchParams.get("e"))),
        linkKeyFromPublic(Buffer.from(serverKey, "base64")),
        Buffer.from(mirror.searchParams.get("s")!, "base64url"),
      ),
    );
    assert.equal((await link(second.id)).mirrors, undefined);

    // Apps report a nest that failed them.
    const report = await server.inject({
      method: "POST",
      url: `/api/nests/${nestId}/report`,
      headers: session,
      payload: { sha256: first.hash, reason: "timeout" },
    });
    assert.equal(report.statusCode, 204);
    const row = (await db.query("SELECT failures, served_bytes FROM nests WHERE id = $1", [nestId])).rows[0];
    assert.equal(Number(row.failures), 1);
    assert.equal(Number(row.served_bytes), 1234);

    // A file it was never given goes; so does one deleted here.
    const stranger = crypto.randomBytes(32).toString("hex");
    await db.query("DELETE FROM attachments WHERE id = $1", [first.id]);
    const cleanup = (
      await nest.send("/api/nests/heartbeat", { ...beat, inventory: [first.hash, stranger] })
    ).json();
    assert.deepEqual(new Set(cleanup.drop), new Set([first.hash, stranger]));

    // Stopping takes it out of the lists at once.
    const paused = (await nest.send("/api/nests/heartbeat", { ...beat, stopping: true })).json();
    assert.equal(paused.state, "paused");
    assert.deepEqual(paused.fetch, []);

    // Unsigned, or signed by another key: refused.
    const forged = nestClient(server);
    forged.setId(nestId);
    assert.equal((await forged.send("/api/nests/heartbeat", beat)).statusCode, 401);
    assert.equal((await server.inject({ method: "POST", url: "/api/nests/heartbeat", payload: beat })).statusCode, 401);

    // Leaving forgets it.
    assert.equal((await nest.send("/api/nests/leave", {})).statusCode, 204);
    assert.equal((await db.query("SELECT 1 FROM nests WHERE id = $1", [nestId])).rows.length, 0);
  } finally {
    await server.close();
  }
});

test("nests: without NESTS=on there are no routes and no mirrors", options, async () => {
  useNestSettings({ enabled: false, copies: 2, maxAgeDays: 30, allowPrivate: false });
  const server = Fastify();
  await server.register(nestsRoutes);

  try {
    assert.equal((await server.inject({ url: "/api/nests/info" })).statusCode, 404);
    assert.equal((await server.inject({ method: "POST", url: "/api/nests/register", payload: {} })).statusCode, 404);
  } finally {
    await server.close();
  }
});
