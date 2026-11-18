import assert from "node:assert/strict";
import crypto from "node:crypto";
import { after, test } from "node:test";
import Fastify from "fastify";
import { readFileSync } from "node:fs";
import path from "node:path";
import { db } from "../src/database.js";
import { chainOrder, eventHash, signatureValid } from "../src/group-events.js";
import { createSession } from "../src/routes/auth.js";
import groupsRoutes from "../src/routes/groups.js";

// Signed group members (src/group-events.ts), against a real PostgreSQL:
// only with DB_TEST=1, like database.test.ts.
const options = { skip: process.env.DB_TEST !== "1" && "DB_TEST=1 not set" };

const users: string[] = [];
const chats: string[] = [];
const WRAPPED = "A".repeat(96);

// The apps' scheme (apps/mobile-web/src/crypto/group-chain.ts), made with
// node:crypto here; the shared vectors below tie the two together.
const der = (prefix: string, key: Uint8Array) => Buffer.concat([Buffer.from(prefix, "hex"), key]);
const X25519_PKCS8 = "302e020100300506032b656e04220420";
const ED25519_PKCS8 = "302e020100300506032b657004220420";
const rawPublic = (pkcs8: Buffer) =>
  Buffer.from(crypto.createPublicKey(crypto.createPrivateKey({ key: pkcs8, format: "der", type: "pkcs8" })).export({ format: "jwk" }).x!, "base64url").toString("base64");
const signingPkcs8 = (key: Uint8Array) =>
  der(ED25519_PKCS8, new Uint8Array(crypto.hkdfSync("sha256", key, new Uint8Array(0), "ostrich/v1 signing", 32)));
const publicKeyOf = (key: Uint8Array) => rawPublic(der(X25519_PKCS8, key));
const signingKeyOf = (key: Uint8Array) => rawPublic(signingPkcs8(key));

type ChainState = { seq: number; head: string };

function makeEvent(state: ChainState | null, chatId: string, type: string, actorId: string, payload: string, key: Uint8Array) {
  const seq = state?.seq ?? 0;
  const body = ["ostrich/v1 group event", chatId, String(seq), state?.head ?? "", type, actorId, payload].join("\n");
  const privateKey = crypto.createPrivateKey({ key: signingPkcs8(key), format: "der", type: "pkcs8" });

  return { seq, body, sig: crypto.sign(null, Buffer.from(body), privateKey).toString("base64") };
}

type Member = { id: string; role: string; publicKey: string; signingKey: string };

const payloads = {
  start: (members: Member[]) => members.map((m) => `${m.id},${m.role},${m.publicKey},${m.signingKey}`).join(";"),
  add: (m: Omit<Member, "role">) => `${m.id},${m.publicKey},${m.signingKey}`,
  remove: (id: string) => id,
  role: (id: string, role: string) => `${id},${role}`,
};

type Account = { id: string; key: Uint8Array; publicKey: string; signingKey: string; headers: Record<string, string> };

async function account(withSigningKey = true): Promise<Account> {
  const key = crypto.randomBytes(32);
  const publicKey = publicKeyOf(key);
  const signingKey = signingKeyOf(key);
  const result = await db.query(
    "INSERT INTO users (username, password_hash, public_key, signing_key) VALUES ($1, 'x', $2, $3) RETURNING id",
    [`t${crypto.randomBytes(6).toString("hex")}`, publicKey, withSigningKey ? signingKey : null],
  );
  const id = result.rows[0].id as string;
  users.push(id);

  return { id, key, publicKey, signingKey, headers: { authorization: `Bearer ${await createSession(id, "test")}` } };
}

const member = (a: Account, role: "owner" | "admin" | "member", signed = true): Member => ({
  id: a.id,
  role,
  publicKey: a.publicKey,
  signingKey: signed ? a.signingKey : "",
});

const info = (epoch: number) => `i1:${epoch}:AAAA`;

after(async () => {
  if (options.skip) {
    return;
  }

  await db.query("DELETE FROM chats WHERE id = ANY($1::uuid[])", [chats]);
  await db.query("DELETE FROM users WHERE id = ANY($1::uuid[])", [users]);
  await db.end();
});

test("groups: members are signed, and the server stores only the right events", options, async () => {
  const server = Fastify({ logger: { level: "error" } });
  await server.register(groupsRoutes);

  const [ann, bob, cat, eve] = [await account(), await account(), await account(), await account()];
  const id = crypto.randomUUID();
  chats.push(id);

  const call = (who: Account, method: "GET" | "POST" | "PUT" | "DELETE", url: string, payload?: object) =>
    server.inject({ method, url, headers: who.headers, payload });
  const chain = async (who = ann): Promise<ChainState> => {
    const { events } = (await call(who, "GET", `/api/chats/${id}/events`)).json();
    return { seq: events.length, head: eventHash(events.at(-1)) };
  };
  const members = async () => {
    const client = await db.connect();
    const order = (await chainOrder(client, id)) ?? [];
    client.release();
    const roles = await db.query("SELECT user_id, role FROM chat_members WHERE chat_id = $1", [id]);
    const role = new Map(roles.rows.map((r) => [r.user_id, r.role]));
    return order.map((m) => [m, role.get(m)]);
  };
  const keysFor = (...accounts: Account[]) => accounts.map((a) => ({ user_id: a.id, wrapped_key: WRAPPED }));

  // Without an event (an older app): refused.
  const body = { id, encrypted_info: info(1), keys: keysFor(ann, bob) };
  assert.equal((await call(ann, "POST", "/api/groups", body)).statusCode, 400);

  // A start that leaves bob out: refused.
  const alone = makeEvent(null, id, "start", ann.id, payloads.start([member(ann, "owner")]), ann.key);
  assert.equal((await call(ann, "POST", "/api/groups", { ...body, event: alone })).statusCode, 409);

  const start = makeEvent(null, id, "start", ann.id, payloads.start([member(ann, "owner"), member(bob, "member")]), ann.key);
  assert.equal((await call(ann, "POST", "/api/groups", { ...body, event: start })).statusCode, 201);
  let state = await chain();

  // Adding cat: the event must carry cat's keys, signed by ann.
  const addCat = (by: Account, s: ChainState, keys = cat) =>
    makeEvent(s, id, "add", by.id, payloads.add({ id: cat.id, publicKey: keys.publicKey, signingKey: keys.signingKey }), by.key);
  const add = (event: object) =>
    call(ann, "POST", `/api/chats/${id}/members`, { user_id: cat.id, wrapped_key: WRAPPED, epoch: 1, event });

  assert.equal((await add(addCat(ann, state, eve))).statusCode, 409, "eve's keys for cat");
  assert.equal((await add({ ...addCat(ann, state), sig: addCat(bob, state).sig })).statusCode, 400, "bob's signature");
  assert.equal((await add(addCat(ann, { ...state, head: "x" }))).statusCode, 409, "old head");
  assert.equal((await add(addCat(ann, state))).statusCode, 200);
  state = await chain(bob);
  assert.deepEqual(await members(), [[ann.id, "owner"], [bob.id, "member"], [cat.id, "member"]]);

  // Older keys and new keys: only against the latest signed members.
  assert.equal((await call(bob, "POST", `/api/chats/${id}/keys/share`, { keys: [] })).statusCode, 404);
  assert.equal((await call(bob, "POST", `/api/chats/${id}/keys/older`, { head: "x", keys: [] })).statusCode, 409);
  assert.equal((await call(bob, "POST", `/api/chats/${id}/keys/older`, { head: state.head, keys: [] })).statusCode, 200);

  const rotate = { epoch: 2, encrypted_info: info(2), keys: keysFor(ann, bob, cat) };
  assert.equal((await call(ann, "POST", `/api/chats/${id}/keys`, rotate)).statusCode, 400, "no head");
  assert.equal((await call(ann, "POST", `/api/chats/${id}/keys`, { ...rotate, head: state.head })).statusCode, 200);

  // Roles: signed by the owner.
  const role = makeEvent(state, id, "role", ann.id, payloads.role(bob.id, "admin"), ann.key);
  assert.equal((await call(ann, "PUT", `/api/chats/${id}/members/${bob.id}/role`, { role: "member", event: role })).statusCode, 409);
  assert.equal((await call(ann, "PUT", `/api/chats/${id}/members/${bob.id}/role`, { role: "admin", event: role })).statusCode, 200);
  state = await chain();

  // Ann leaves: the server writes "gone", bob (first admin) is the owner
  // for the server and for the chain alike.
  assert.equal((await call(ann, "DELETE", `/api/chats/${id}/members/${ann.id}`)).statusCode, 200);
  state = await chain(bob);
  assert.deepEqual(await members(), [[bob.id, "owner"], [cat.id, "member"]]);

  // Removing: signed, and the system message points at the event.
  const remove = makeEvent(state, id, "remove", bob.id, payloads.remove(cat.id), bob.key);
  const removed = await call(bob, "DELETE", `/api/chats/${id}/members/${cat.id}`, {
    epoch: 3,
    encrypted_info: info(3),
    keys: keysFor(bob),
    event: remove,
  });
  assert.equal(removed.statusCode, 200);
  const message = await db.query("SELECT content FROM messages WHERE chat_id = $1 AND kind = 'system' ORDER BY created_at DESC, id LIMIT 3", [id]);
  assert.ok(message.rows.some((row) => JSON.parse(row.content).type === "removed" && JSON.parse(row.content).seq === remove.seq));
  assert.deepEqual(await members(), [[bob.id, "owner"]]);
});

test("groups: one made before signing is started by an admin, a later signing key given by one", options, async () => {
  const server = Fastify({ logger: { level: "error" } });
  await server.register(groupsRoutes);

  const [ann, old] = [await account(), await account(false)];
  const id = crypto.randomUUID();
  chats.push(id);
  await db.query("INSERT INTO chats (id, type, encrypted_info, key_epoch) VALUES ($1, 'group', $2, 1)", [id, info(1)]);
  await db.query("INSERT INTO chat_members (chat_id, user_id, role) VALUES ($1, $2, 'owner'), ($1, $3, 'member')", [id, ann.id, old.id]);

  const call = (who: Account, payload: object) =>
    server.inject({ method: "POST", url: `/api/chats/${id}/events`, headers: who.headers, payload });

  // Changes wait for the start.
  const early = makeEvent({ seq: 0, head: "" }, id, "role", ann.id, payloads.role(old.id, "admin"), ann.key);
  const role = await server.inject({
    method: "PUT",
    url: `/api/chats/${id}/members/${old.id}/role`,
    headers: ann.headers,
    payload: { role: "admin", event: early },
  });
  assert.equal(role.statusCode, 400);

  // A member cannot start it; the owner does, with the older app's member
  // listed without a signing key.
  const start = makeEvent(null, id, "start", ann.id, payloads.start([member(ann, "owner"), member(old, "member", false)]), ann.key);
  assert.equal((await call(old, { event: start })).statusCode, 403);
  assert.equal((await call(ann, { event: start })).statusCode, 200);
  assert.equal((await call(ann, { event: start })).statusCode, 409, "only once");

  const events = (await server.inject({ url: `/api/chats/${id}/events`, headers: ann.headers })).json().events;
  const started = { seq: 1, head: eventHash(events[0]) };

  // The older app updates and sets its key: an admin signs it in.
  const key = makeEvent(started, id, "add", ann.id, payloads.add(member(old, "member")), ann.key);
  assert.equal((await call(ann, { event: key })).statusCode, 400, "not set on the server yet");
  await server.inject({ method: "PUT", url: "/api/auth/signing-key", headers: old.headers, payload: { signing_key: old.signingKey } });
  await db.query("UPDATE users SET signing_key = $2 WHERE id = $1", [old.id, old.signingKey]);
  assert.equal((await call(ann, { event: key })).statusCode, 200);

  const after = (await server.inject({ url: `/api/chats/${id}/events`, headers: ann.headers })).json().events;
  assert.equal(after.length, 2);
  assert.ok(after[1].body.endsWith(old.signingKey));
});

test("group events: the apps' vectors hash and verify the same here", () => {
  const v = JSON.parse(readFileSync(path.join(__dirname, "../../../shared/test-vectors/crypto-vectors.json"), "utf8"));
  const g = v.group_chain;
  const key = (b64: string) => new Uint8Array(Buffer.from(b64, "base64"));

  assert.equal(signingKeyOf(key(v.private_key_a)), g.signing_key_a);
  assert.equal(publicKeyOf(key(v.private_key_a)), v.public_key_a);
  assert.ok(signatureValid(g.signing_key_a, g.events[0].body, g.events[0].sig));
  assert.ok(!signatureValid(g.signing_key_b, g.events[0].body, g.events[0].sig));
  assert.equal(eventHash(g.events.at(-1)), g.head);
  assert.deepEqual(makeEvent({ seq: 1, head: eventHash(g.events[0]) }, v.group_id, "add", v.sender_id, g.events[1].body.split("\n")[6], key(v.private_key_a)), g.events[1]);
});
