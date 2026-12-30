import assert from "node:assert/strict";
import crypto from "node:crypto";
import { after, before, test } from "node:test";
import Fastify from "fastify";
import { unlink } from "node:fs/promises";
import { attachmentPath, DAILY_UPLOAD_BYTES, ensureAttachmentsDir, insertWithinQuota } from "../src/attachments.js";
import { db } from "../src/database.js";
import { checkSwitches } from "../src/disappear.js";
import { hangUp, startCall } from "../src/calls.js";
import { createMessage } from "../src/messages.js";
import { hashPassword } from "../src/passwords.js";
import { createSession } from "../src/routes/auth.js";
import attachmentsRoutes from "../src/routes/attachments.js";
import chatsRoutes from "../src/routes/chats.js";
import messagesRoutes from "../src/routes/messages.js";
import recoveryRoutes from "../src/routes/recovery.js";
import serverViewRoutes from "../src/routes/server-view.js";
import { ensureRooms, joinRoom, leaveRoom, listRooms, reportMessage, REPORTER_MIN_AGE_MS, ROOM_CAPACITY, SEND_LIMIT } from "../src/rooms.js";
import { MemoryState, useSharedState } from "../src/shared-state.js";

// The SQL itself, against a real PostgreSQL with the migrations applied
// (npm run db:migrate): only with DB_TEST=1, as in CI. Its rows are
// removed afterwards.
const options = { skip: process.env.DB_TEST !== "1" && "DB_TEST=1 not set" };

const users: string[] = [];
const chats: string[] = [];
const HOUR = 60 * 60 * 1000;

async function user() {
  const name = `t${crypto.randomBytes(6).toString("hex")}`;
  const result = await db.query("INSERT INTO users (username, password_hash) VALUES ($1, 'x') RETURNING id", [name]);
  users.push(result.rows[0].id);
  return result.rows[0].id as string;
}

async function directChat(...members: string[]) {
  const result = await db.query("INSERT INTO chats (type) VALUES ('direct') RETURNING id");
  const chatId = result.rows[0].id as string;
  chats.push(chatId);

  for (const member of members) {
    await db.query("INSERT INTO chat_members (chat_id, user_id) VALUES ($1, $2)", [chatId, member]);
  }

  return chatId;
}

// A switch of `userId` that went off `ago` ms before, with one message
// left to send in `chatId`.
async function wentOff(userId: string, chatId: string, ago: number) {
  const id = crypto.randomUUID();
  await db.query("INSERT INTO disappear_switches (user_id, days, triggered_at) VALUES ($1, 2, $2)", [
    userId,
    new Date(Date.now() - ago),
  ]);
  await db.query("INSERT INTO disappear_messages (id, user_id, chat_id, content) VALUES ($1, $2, $3, 'e2:AAAA')", [
    id,
    userId,
    chatId,
  ]);
  return id;
}

const sent = async (id: string) => (await db.query("SELECT 1 FROM messages WHERE id = $1", [id])).rows.length;
const left = async (id: string) => (await db.query("SELECT 1 FROM disappear_messages WHERE id = $1", [id])).rows.length;

const state = new MemoryState();

before(() => {
  useSharedState(state);
});

after(async () => {
  if (options.skip) {
    return;
  }

  await db.query("DELETE FROM chats WHERE id = ANY($1::uuid[]) OR type = 'room'", [chats]);
  await db.query("DELETE FROM users WHERE id = ANY($1::uuid[])", [users]);
  await db.end();
});

test("a reaction is set, changed and taken back", options, async () => {
  const ann = await user();
  const bob = await user();
  const chatId = await directChat(ann, bob);
  const messageId = crypto.randomUUID();
  await db.query("INSERT INTO messages (id, chat_id, sender_id, content) VALUES ($1, $2, $3, 'e2:AAAA')", [
    messageId,
    chatId,
    ann,
  ]);

  const server = Fastify();
  await server.register(messagesRoutes);
  const headers = { authorization: `Bearer ${await createSession(bob, "test")}` };
  const react = (emoji: string | null) =>
    server.inject({ method: "PUT", url: `/api/chats/${chatId}/messages/${messageId}/reaction`, headers, payload: { emoji } });

  const set = await react("👍");
  assert.equal(set.statusCode, 200, set.body);
  assert.deepEqual(set.json().reactions.map((r: { emoji: string }) => r.emoji), ["👍"]);
  const changed = await react("🔥");
  assert.deepEqual(changed.json().reactions.map((r: { emoji: string }) => r.emoji), ["🔥"]);
  const removed = await react(null);
  assert.equal(removed.statusCode, 200, removed.body);
  assert.deepEqual(removed.json().reactions, []);
});

test("the server's view of a message", options, async () => {
  const ann = await user();
  const bob = await user();
  const chatId = await directChat(ann, bob);
  const messageId = crypto.randomUUID();
  await db.query("INSERT INTO messages (id, chat_id, sender_id, content) VALUES ($1, $2, $3, 'e2:AAAA')", [
    messageId,
    chatId,
    ann,
  ]);

  const server = Fastify();
  await server.register(serverViewRoutes);
  const token = await createSession(bob, "test");

  const message = await server.inject({
    url: `/api/chats/${chatId}/messages/${messageId}/server-view`,
    headers: { authorization: `Bearer ${token}` },
  });
  assert.equal(message.statusCode, 200, message.body);
  assert.equal(message.json().message.content, "e2:AAAA");

  const chat = await server.inject({
    url: `/api/chats/${chatId}/server-view`,
    headers: { authorization: `Bearer ${token}` },
  });
  assert.equal(chat.statusCode, 200, chat.body);
  assert.equal(chat.json().stats.messages, 1);

  await server.close();
});

test("\"If I disappear\": what was left after going off is sent while the user stays away", options, async () => {
  const away = await user();
  const back = await user();
  const friend = await user();

  const waiting = await wentOff(away, await directChat(away, friend), HOUR);
  // Logged in since it went off: what is left stays for them to see.
  const kept = await wentOff(back, await directChat(back, friend), HOUR);
  await createSession(back, "test");

  await checkSwitches();

  assert.equal(await sent(waiting), 1);
  assert.equal(await left(waiting), 0);
  assert.equal(await sent(kept), 0);
  assert.equal(await left(kept), 1);
});

test("\"If I disappear\": a message sent before the try was cut off is not sent twice", options, async () => {
  const away = await user();
  const chatId = await directChat(away, await user());
  const id = await wentOff(away, chatId, HOUR);
  await db.query("INSERT INTO messages (id, chat_id, sender_id, content) VALUES ($1, $2, $3, 'e2:AAAA')", [id, chatId, away]);

  await checkSwitches();

  assert.equal(await sent(id), 1);
  assert.equal(await left(id), 0);
});

test("parallel uploads stay within the daily quota", options, async () => {
  const uploader = await user();
  const size = Math.floor(DAILY_UPLOAD_BYTES * 0.4);

  const saved = await Promise.all(
    Array.from({ length: 5 }, () => insertWithinQuota(crypto.randomUUID(), uploader, size, null)),
  );

  assert.equal(saved.filter(Boolean).length, 2);
});

// A room message of `personaId`, as clients send it (room key, epoch 0).
const roomMessage = (roomId: string, personaId: string) =>
  createMessage(roomId, personaId, "e3:0:AAAA", null, crypto.randomUUID());

async function enter(roomId: string, nickname = `n${crypto.randomBytes(5).toString("hex")}`) {
  const account = await user();
  const result = await joinRoom(account, roomId, nickname);
  assert.ok("personaId" in result, JSON.stringify(result));
  return { account, persona: result.personaId };
}

test("rooms: inside, the user is only their persona", options, async () => {
  await ensureRooms();
  const [room] = await listRooms(await user());
  const ann = await enter(room.id, "Parrot_34");

  assert.deepEqual(await joinRoom(await user(), room.id, "parrot_34"), { error: "name_taken" });
  assert.deepEqual(await joinRoom(ann.account, room.id, "owl_1"), { error: "already_in" });

  const bob = await enter(room.id);
  const server = Fastify();
  await server.register(chatsRoutes);
  await server.register(messagesRoutes);
  const as = async (account: string) => ({ authorization: `Bearer ${await createSession(account, "test")}` });

  const sent = await server.inject({
    method: "POST",
    url: `/api/chats/${room.id}/messages`,
    headers: await as(ann.account),
    payload: { id: crypto.randomUUID(), content: "e3:0:AAAA" },
  });
  assert.equal(sent.statusCode, 201, sent.body);
  assert.equal(sent.json().message.sender_id, ann.persona);
  assert.equal(sent.json().message.sender_username, "Parrot_34");

  const list = await server.inject({ url: "/api/chats", headers: await as(bob.account) });
  const listed = list.json().chats.find((chat: { id: string }) => chat.id === room.id);
  assert.equal(listed.self_id, bob.persona);
  assert.ok(listed.room_key);
  assert.equal(listed.last_message.sender_id, ann.persona);
  assert.equal(listed.unread_count, 1);
  assert.ok(!list.body.includes(ann.account), "the real account never shows");

  // Reading is told only to the reader's own devices.
  const told: string[][] = [];
  state.subscribe((event) => {
    if (event.type === "deliver" && event.data.includes('"type":"read"')) told.push(event.userIds);
  });
  const read = await server.inject({
    method: "POST",
    url: `/api/chats/${room.id}/read`,
    headers: await as(bob.account),
    payload: { message_id: sent.json().message.id },
  });
  assert.equal(read.statusCode, 200, read.body);
  assert.deepEqual(told, [[bob.account]]);

  // Nobody deletes the room, and outsiders do not read it.
  const deleted = await server.inject({ method: "DELETE", url: `/api/chats/${room.id}`, headers: await as(ann.account) });
  assert.equal(deleted.statusCode, 403);
  const outsider = await server.inject({ url: `/api/chats/${room.id}/messages`, headers: await as(await user()) });
  assert.equal(outsider.statusCode, 403);

  // Leaving keeps what was written.
  assert.equal(await leaveRoom(ann.account, room.id), true);
  const history = await server.inject({ url: `/api/chats/${room.id}/messages`, headers: await as(bob.account) });
  assert.equal(history.json().messages.length, 1);
  await server.close();
});

test("rooms: reports delete a message and mute its author", options, async () => {
  await ensureRooms();
  const [room] = await listRooms(await user());
  const author = await enter(room.id);
  const sent = await roomMessage(room.id, author.persona);
  assert.ok("message" in sent);

  assert.deepEqual(await reportMessage(author.account, room.id, sent.message.id), { error: "own_message" });

  // A new account's report is kept but does not count.
  const young = await enter(room.id);
  assert.deepEqual(await reportMessage(young.account, room.id, sent.message.id), { deleted: false });

  for (let i = 0; i < 3; i++) {
    const reporter = await enter(room.id);
    await db.query("UPDATE users SET created_at = NOW() - make_interval(secs => $2) WHERE id = $1", [
      reporter.account,
      REPORTER_MIN_AGE_MS / 1000 + 60,
    ]);
    assert.deepEqual(await reportMessage(reporter.account, room.id, sent.message.id), { deleted: i === 2 });
  }

  const muted = await roomMessage(room.id, author.persona);
  assert.ok("error" in muted && muted.error === "room_muted");
});

test("rooms: sending too fast", options, async () => {
  await ensureRooms();
  const [room] = await listRooms(await user());
  const { account, persona } = await enter(room.id);

  for (let i = 0; i < SEND_LIMIT; i++) {
    assert.ok("message" in (await roomMessage(room.id, persona)));
  }

  assert.deepEqual(await roomMessage(room.id, persona), { error: "room_too_fast" });

  // Coming back under a new name does not start afresh.
  assert.equal(await leaveRoom(account, room.id), true);
  const again = await joinRoom(account, room.id, `n${crypto.randomBytes(5).toString("hex")}`);
  assert.ok("personaId" in again);
  assert.deepEqual(await roomMessage(room.id, again.personaId), { error: "room_too_fast" });
});

test("rooms: a new one opens when more than half of the places are taken", options, async () => {
  await ensureRooms();
  const before = await listRooms(await user());
  const free = before.length * ROOM_CAPACITY / 2 - before.reduce((sum, room) => sum + room.member_count, 0);

  for (let i = 0; i <= free; i++) {
    await enter(before[i % before.length].id);
  }

  const after = await listRooms(await user());
  assert.equal(after.length, before.length + 1);
  assert.equal(after.at(-1)!.name, `room_${String(before.length + 1).padStart(2, "0")}`);
});

test("rooms: a persona sends the files its account uploaded", options, async () => {
  await ensureRooms();
  const [room] = await listRooms(await user());
  const { account, persona } = await enter(room.id);
  const file = crypto.randomUUID();
  assert.ok(await insertWithinQuota(file, account, 100, null));

  const sent = await createMessage(room.id, persona, "e3:0:AAAA", null, crypto.randomUUID(), [file]);
  assert.ok("message" in sent, JSON.stringify(sent));
});

test("calls: only after an answer, and a hidden status gives nothing away", options, async () => {
  const state = new MemoryState();
  useSharedState(state);

  const caller = await user();
  const callee = await user();
  const chatId = await directChat(caller, callee);
  const side = { userId: caller, tokenHash: "session", socketId: "socket" };
  const start = () => startCall(side, chatId, crypto.randomUUID(), "c1:AAAA");
  const end = async () => hangUp(side, (await state.getValue(`call-user:${caller}`))!);

  assert.deepEqual(await start(), { error: "not_replied" });

  await db.query("INSERT INTO messages (chat_id, sender_id, content) VALUES ($1, $2, 'e2:AAAA')", [chatId, callee]);

  // Status shown: the caller is told.
  assert.deepEqual(await start(), { error: "unavailable" });
  await state.addSocket(callee, "their-session");
  await state.setValue(`call-user:${callee}`, "their-call", 60_000);
  assert.deepEqual(await start(), { error: "busy" });

  // Status hidden: it rings in both cases, and leaves their call alone.
  await db.query("UPDATE users SET show_presence = FALSE WHERE id = $1", [callee]);

  assert.deepEqual(await start(), { ok: true });
  await end();
  assert.equal(await state.getValue(`call-user:${callee}`), "their-call");

  await state.removeSocket(callee, "their-session");
  await state.deleteValues([`call-user:${callee}`]);

  assert.deepEqual(await start(), { ok: true });
  // Offline, so free to call as soon as they are back.
  assert.equal(await state.getValue(`call-user:${callee}`), null);
  await end();
});

test("recovery: wrong passwords are counted per account across addresses", options, async () => {
  useSharedState(new MemoryState());

  const name = `t${crypto.randomBytes(6).toString("hex")}`;
  const created = await db.query("INSERT INTO users (username, password_hash) VALUES ($1, $2) RETURNING id", [
    name,
    await hashPassword("right password"),
  ]);
  users.push(created.rows[0].id);

  const server = Fastify();
  await server.register(recoveryRoutes);

  const ask = (password: string, address: string) =>
    server.inject({
      method: "POST",
      url: "/api/recovery/requests",
      remoteAddress: address,
      payload: { username: name, password, public_key: `${"A".repeat(43)}=` },
    });

  for (let i = 0; i < 20; i++) {
    assert.equal((await ask("wrong password", `10.0.0.${i}`)).statusCode, 401);
  }

  // A new address, and even the right password, until the hour is over.
  assert.equal((await ask("right password", "10.0.1.1")).statusCode, 429);
  await server.close();
});

test("attachments: the hash of each file is kept, and a file that arrives otherwise is refused", options, async () => {
  await ensureAttachmentsDir();
  const uploader = await user();
  const server = Fastify();
  await server.register(attachmentsRoutes);
  const token = await createSession(uploader, "test");
  const ids: string[] = [];

  const sealed = crypto.randomBytes(1000);
  const hash = crypto.createHash("sha256").update(sealed).digest("hex");

  const upload = (headers: Record<string, string>, body: Buffer = sealed) => {
    const id = crypto.randomUUID();
    ids.push(id);

    return server
      .inject({
        method: "PUT",
        url: `/api/attachments/${id}`,
        headers: { authorization: `Bearer ${token}`, "content-type": "application/octet-stream", ...headers },
        payload: body,
      })
      .then((response) => ({ id, response }));
  };

  const stored = async (id: string) =>
    (await db.query("SELECT encode(sha256, 'hex') AS sha256 FROM attachments WHERE id = $1", [id])).rows[0];

  try {
    // With the hash the app put in the message.
    const ok = await upload({ "x-content-sha256": hash });
    assert.equal(ok.response.statusCode, 201, ok.response.body);
    assert.equal(ok.response.json().sha256, hash);
    assert.equal((await stored(ok.id)).sha256, hash);

    // Older apps send none: the server still knows it.
    const old = await upload({});
    assert.equal(old.response.statusCode, 201, old.response.body);
    assert.equal((await stored(old.id)).sha256, hash);

    // Changed on the way: refused, nothing kept.
    const changed = Buffer.from(sealed);
    changed[10] ^= 1;
    const bad = await upload({ "x-content-sha256": hash }, changed);
    assert.equal(bad.response.statusCode, 400);
    assert.equal(await stored(bad.id), undefined);

    const malformed = await upload({ "x-content-sha256": hash.toUpperCase() });
    assert.equal(malformed.response.statusCode, 400);
    assert.equal(await stored(malformed.id), undefined);

    // A copy (forwarding) has the same bytes, so the same hash.
    const copy = crypto.randomUUID();
    ids.push(copy);
    const copied = await server.inject({
      method: "POST",
      url: `/api/attachments/${ok.id}/copy`,
      headers: { authorization: `Bearer ${token}` },
      payload: { id: copy },
    });
    assert.equal(copied.statusCode, 201, copied.body);
    assert.equal(copied.json().sha256, hash);
    assert.equal((await stored(copy)).sha256, hash);
  } finally {
    await server.close();

    for (const id of ids) {
      await unlink(attachmentPath(id)).catch(() => {});
    }
  }
});

test("attachments: a short-lived link downloads the file without the session", options, async () => {
  await ensureAttachmentsDir();
  const owner = await user();
  const stranger = await user();
  const server = Fastify();
  await server.register(attachmentsRoutes);
  const as = async (account: string) => ({ authorization: `Bearer ${await createSession(account, "test")}` });

  const id = crypto.randomUUID();
  const sealed = crypto.randomBytes(500);
  const hash = crypto.createHash("sha256").update(sealed).digest("hex");

  try {
    const uploaded = await server.inject({
      method: "PUT",
      url: `/api/attachments/${id}`,
      headers: { ...(await as(owner)), "content-type": "application/octet-stream" },
      payload: sealed,
    });
    assert.equal(uploaded.statusCode, 201, uploaded.body);

    // Only for someone who may read it.
    const refused = await server.inject({ url: `/api/attachments/${id}/link`, headers: await as(stranger) });
    assert.equal(refused.statusCode, 404);

    const link = await server.inject({ url: `/api/attachments/${id}/link`, headers: await as(owner) });
    assert.equal(link.statusCode, 200, link.body);
    const { url, expires_at } = link.json();
    assert.match(url, new RegExp(`^/api/blobs/${id}\\?e=\\d+&s=[A-Za-z0-9_-]{86}$`));
    assert.ok(Date.parse(expires_at) > Date.now());
    assert.ok(!url.includes(owner));

    // No session needed.
    const file = await server.inject({ url });
    assert.equal(file.statusCode, 200, file.body);
    assert.deepEqual(file.rawPayload, sealed);
    assert.equal(file.headers["x-content-sha256"], hash);
    assert.equal(file.headers["cache-control"], "private, no-store");

    // Changed in any way, it stops working.
    const [path, query] = url.split("?");
    const params = new URLSearchParams(query);
    const later = `${path}?e=${Number(params.get("e")) + 60}&s=${params.get("s")}`;
    assert.equal((await server.inject({ url: later })).statusCode, 403);
    const elsewhere = url.replace(id, crypto.randomUUID());
    assert.equal((await server.inject({ url: elsewhere })).statusCode, 403);
    assert.equal((await server.inject({ url: path })).statusCode, 400);

    // The key that checks links.
    const key = await server.inject({ url: "/api/blobs/key" });
    assert.equal(key.statusCode, 200);
    assert.equal(Buffer.from(key.json().key, "base64").length, 32);
  } finally {
    await server.close();
    await unlink(attachmentPath(id)).catch(() => {});
  }
});
