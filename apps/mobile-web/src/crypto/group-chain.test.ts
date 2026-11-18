/// <reference types="node" />
// The signed members of a group: shared vectors (also read by
// apps/cli/group_chain_test.go) and what must be refused.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { fromBase64, safetyCodeV2, signingKeyOf } from "./crypto.ts";
import { goneEvent, makeEvent, payloads, verifyChain, type SignedEvent } from "./group-chain.ts";

const v = JSON.parse(
  readFileSync(new URL("../../../../shared/test-vectors/crypto-vectors.json", import.meta.url), "utf8"),
);
const g = v.group_chain;
const chat = v.group_id;
const keys = { a: fromBase64(v.private_key_a), b: fromBase64(v.private_key_b), c: fromBase64(g.private_key_c) };
const ids = { a: v.sender_id, b: v.member_id_b, c: g.member_id_c };
const events = g.events as SignedEvent[];

// The state after the first n events of the vectors.
function stateAfter(n: number) {
  const result = verifyChain(chat, events.slice(0, n));
  assert.ok(result.ok);
  return result.state;
}

function refused(chain: SignedEvent[], reason: string) {
  const result = verifyChain(chat, chain);
  assert.equal(result.ok, false);
  assert.equal(!result.ok && result.reason, reason);
}

test("signing keys and the v2 safety code", () => {
  assert.equal(signingKeyOf(keys.a), g.signing_key_a);
  assert.equal(signingKeyOf(keys.c), g.signing_key_c);
  const a = { publicKey: v.public_key_a, signingKey: g.signing_key_a };
  const b = { publicKey: v.public_key_b, signingKey: g.signing_key_b };
  assert.deepEqual(safetyCodeV2(a, b), g.safety_code_v2);
  assert.deepEqual(safetyCodeV2(b, a), g.safety_code_v2);
});

test("the vectors' chain verifies to B alone, as owner", () => {
  const result = verifyChain(chat, events);
  assert.ok(result.ok);
  assert.equal(result.state.head, g.head);
  assert.deepEqual(result.state.members, g.final_members);
});

test("events are made byte for byte as in the vectors", () => {
  const c = stateAfter(2).members[2];
  const remade = makeEvent(stateAfter(1), chat, "add", ids.a, payloads.add(c), keys.a);
  assert.deepEqual(remade, events[1]);
});

test("a member cannot add anyone", () => {
  const c = stateAfter(2).members[2];
  const forged = makeEvent(stateAfter(2), chat, "add", ids.c, payloads.add({ ...c, id: "11111111-2222-4333-8444-555555555555" }), keys.c);
  refused([...events.slice(0, 2), forged], "add not by an admin");
});

test("a server cannot sign for someone", () => {
  const ghost = makeEvent(stateAfter(1), chat, "add", ids.a, payloads.add({
    id: "11111111-2222-4333-8444-555555555555",
    publicKey: v.public_key_b,
    signingKey: g.signing_key_b,
  }), keys.b);
  refused([events[0], ghost], "bad signature");
});

test("a changed body, a skipped event and a second start are refused", () => {
  refused([events[0], { ...events[1], body: events[1].body.replace(",", ";") }], "bad signature");
  refused([events[0], events[2]], "event out of place");
  refused([events[0], { ...events[0], seq: 1 }], "event out of place");
  refused([], "no start");
});

test("an admin cannot remove the owner, nor a demoted one add", () => {
  const afterRole = stateAfter(3);
  const removeOwner = makeEvent(afterRole, chat, "remove", ids.b, payloads.remove(ids.a), keys.b);
  refused([...events.slice(0, 3), removeOwner], "remove not allowed");

  const demote = makeEvent(afterRole, chat, "role", ids.a, payloads.role(ids.b, "member"), keys.a);
  const ok = verifyChain(chat, [...events.slice(0, 3), demote]);
  assert.ok(ok.ok);
  const add = makeEvent(ok.state, chat, "add", ids.b, payloads.add({ id: "11111111-2222-4333-8444-555555555555", publicKey: v.public_key_a, signingKey: g.signing_key_a }), keys.b);
  refused([...events.slice(0, 3), demote, add], "add not by an admin");
});

test("gone: unsigned, and hands ownership over", () => {
  const gone = goneEvent(stateAfter(3), chat, ids.a);
  assert.deepEqual(gone, events[3]);
  refused([...events.slice(0, 3), { ...gone, sig: events[2].sig }], "malformed event");

  const result = verifyChain(chat, [...events.slice(0, 3), gone]);
  assert.ok(result.ok);
  assert.deepEqual(result.state.members.map((m) => [m.id, m.role]), [[ids.b, "owner"], [ids.c, "member"]]);
});

test("a member without a signing key gets one from an admin, and only then signs", () => {
  const a = stateAfter(1).members[0];
  const b = { ...stateAfter(1).members[1], signingKey: "" };
  const start = makeEvent(null, chat, "start", ids.a, payloads.start([a, b]), keys.a);
  const started = verifyChain(chat, [start]);
  assert.ok(started.ok);
  const makeAdmin = makeEvent(started.state, chat, "role", ids.a, payloads.role(ids.b, "admin"), keys.a);
  const before = verifyChain(chat, [start, makeAdmin]);
  assert.ok(before.ok);

  const cannot = makeEvent(before.state, chat, "add", ids.b, payloads.add({ id: ids.c, publicKey: v.public_key_a, signingKey: g.signing_key_c }), keys.b);
  refused([start, makeAdmin, cannot], "bad signature");

  const key = makeEvent(before.state, chat, "add", ids.a, payloads.add({ ...b, signingKey: g.signing_key_b }), keys.a);
  const after = verifyChain(chat, [start, makeAdmin, key]);
  assert.ok(after.ok);
  assert.equal(after.state.members[1].signingKey, g.signing_key_b);

  const again = makeEvent(after.state, chat, "add", ids.a, payloads.add({ ...b, signingKey: g.signing_key_c }), keys.a);
  refused([start, makeAdmin, key, again], "already a member");
});
