// Who is in a group, signed: the members' apps wrap the group's keys only
// for members this chain proves, with the keys written in it, so the
// server cannot add a member of its own (SECURITY.md). The CLI
// (apps/cli/group_chain.go) and the backend (apps/server/src/group-events.ts)
// read the same events; shared/test-vectors/crypto-vectors.json checks both.
//
// An event is a text, signed as it is (Ed25519, crypto.ts signingKeyOf):
//   body = "ostrich/v1 group event" \n chat \n seq \n prev \n type \n actor \n payload
//   prev = base64(SHA-256(previous body ‖ previous signature)), "" for seq 0
// Types, and what the payload holds:
//   start   members "id,role,public key,signing key" joined by ";", in order
//           of joining (the group's creation, or its first event once
//           groups were signed: an owner or admin signs who was there)
//   add     "id,public key,signing key" (owner, admins); also gives a member
//           without a signing key yet (an older app) theirs
//   remove  "id" (owner: anyone; admins: members)
//   role    "id,admin" or "id,member" (owner)
//   gone    "" unsigned, written by the server when the actor left or their
//           account was deleted: it only takes access away, so the server
//           may write it for anyone (it could stop serving them anyway)
// A signing key may be "" (not set up yet): that member cannot sign. When
// the owner is gone, the first admin to have joined becomes the owner, else
// the first member, as the server does.

import { sha256 } from "@noble/hashes/sha2.js";
import { fromBase64, sign, signatureValid, toBase64 } from "./crypto.ts";

export type Role = "owner" | "admin" | "member";

export type ChainMember = {
  id: string;
  role: Role;
  publicKey: string;
  signingKey: string;
};

// As stored and sent: the signed text and its signature.
export type SignedEvent = { seq: number; body: string; sig: string };

export type EventType = "start" | "add" | "remove" | "role" | "gone";

export type ChainState = {
  // The next event's seq and prev.
  seq: number;
  head: string;
  // In order of joining.
  members: ChainMember[];
};

export type Verified =
  | { ok: true; state: ChainState }
  | { ok: false; reason: string; seq: number; state: ChainState | null };

const PREFIX = "ostrich/v1 group event";
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
// base64 of 32 bytes.
const KEY = /^[A-Za-z0-9+/]{43}=$/;
// Or "" for a signing key not set up yet.
const SIGNING_KEY = /^([A-Za-z0-9+/]{43}=)?$/;

const utf8 = (text: string) => new TextEncoder().encode(text);

function concat(a: Uint8Array, b: Uint8Array) {
  const out = new Uint8Array(a.length + b.length);
  out.set(a, 0);
  out.set(b, a.length);
  return out;
}

export function eventHash(event: SignedEvent) {
  return toBase64(sha256(concat(utf8(event.body), event.sig ? fromBase64(event.sig) : new Uint8Array(0))));
}

const memberText = (m: ChainMember) => `${m.id.toLowerCase()},${m.role},${m.publicKey},${m.signingKey}`;

export const payloads = {
  start: (members: ChainMember[]) => members.map(memberText).join(";"),
  add: (m: Pick<ChainMember, "id" | "publicKey" | "signingKey">) => `${m.id.toLowerCase()},${m.publicKey},${m.signingKey}`,
  remove: (id: string) => id.toLowerCase(),
  role: (id: string, role: "admin" | "member") => `${id.toLowerCase()},${role}`,
};

// The next event, signed by `privateKey` (the actor's).
export function makeEvent(
  state: ChainState | null,
  chatId: string,
  type: Exclude<EventType, "gone">,
  actorId: string,
  payload: string,
  privateKey: Uint8Array,
): SignedEvent {
  const seq = state?.seq ?? 0;
  const body = [PREFIX, chatId.toLowerCase(), String(seq), state?.head ?? "", type, actorId.toLowerCase(), payload].join("\n");

  return { seq, body, sig: sign(privateKey, utf8(body)) };
}

// The server's "gone" for the actor (what the backend writes; here for tests).
export function goneEvent(state: ChainState, chatId: string, actorId: string): SignedEvent {
  const body = [PREFIX, chatId.toLowerCase(), String(state.seq), state.head, "gone", actorId.toLowerCase(), ""].join("\n");
  return { seq: state.seq, body, sig: "" };
}

type Parsed = { chat: string; seq: number; prev: string; type: EventType; actor: string; payload: string };

function parse(body: string): Parsed | null {
  const fields = body.split("\n");

  if (fields.length !== 7 || fields[0] !== PREFIX || !/^(0|[1-9][0-9]{0,8})$/.test(fields[2])) {
    return null;
  }

  const [, chat, seq, prev, type, actor, payload] = fields;

  if (!["start", "add", "remove", "role", "gone"].includes(type) || !UUID.test(actor)) {
    return null;
  }

  return { chat, seq: Number(seq), prev, type: type as EventType, actor, payload };
}

function parseMember(text: string, withRole: boolean): ChainMember | null {
  const parts = text.split(",");

  if (parts.length !== (withRole ? 4 : 3)) {
    return null;
  }

  const [id, role, publicKey, signingKey] = withRole ? parts : [parts[0], "member", parts[1], parts[2]];

  if (!UUID.test(id) || !["owner", "admin", "member"].includes(role) || !KEY.test(publicKey) || !SIGNING_KEY.test(signingKey)) {
    return null;
  }

  return { id, role: role as Role, publicKey, signingKey };
}

// The owner left: the first admin to have joined, else the first member.
function handOver(members: ChainMember[]) {
  const heir = members.find((m) => m.role === "admin") ?? members[0];

  return members.map((m) => (m === heir ? { ...m, role: "owner" as Role } : m));
}

// Applies one event; the new state, or why it is refused.
function apply(state: ChainState | null, chatId: string, event: SignedEvent): ChainState | string {
  const e = parse(event.body);

  if (!e) {
    return "malformed event";
  }

  if (e.chat !== chatId.toLowerCase() || e.seq !== event.seq || e.seq !== (state?.seq ?? 0) || e.prev !== (state?.head ?? "")) {
    return "event out of place";
  }

  const next = (members: ChainMember[]): ChainState => ({ seq: e.seq + 1, head: eventHash(event), members });

  if (e.type === "start") {
    if (state) {
      return "second start";
    }

    const members = e.payload.split(";").map((m) => parseMember(m, true));

    if (members.some((m) => !m) || new Set(members.map((m) => m!.id)).size !== members.length) {
      return "malformed members";
    }

    const list = members as ChainMember[];
    const actor = list.find((m) => m.id === e.actor);

    if (list.filter((m) => m.role === "owner").length !== 1 || !actor || actor.role === "member") {
      return "start not by the owner or an admin";
    }

    return signatureValid(actor.signingKey, utf8(event.body), event.sig) ? next(list) : "bad signature";
  }

  if (!state) {
    return "no start";
  }

  const actor = state.members.find((m) => m.id === e.actor);

  if (!actor) {
    return "actor not a member";
  }

  if (e.type === "gone") {
    if (event.sig !== "" || e.payload !== "") {
      return "malformed event";
    }
  } else if (!signatureValid(actor.signingKey, utf8(event.body), event.sig)) {
    return "bad signature";
  }

  switch (e.type) {
    case "gone": {
      const rest = state.members.filter((m) => m !== actor);
      return next(actor.role === "owner" && rest.length > 0 ? handOver(rest) : rest);
    }

    case "add": {
      const added = parseMember(e.payload, false);

      if (!added) {
        return "malformed member";
      }

      if (actor.role === "member") {
        return "add not by an admin";
      }

      const known = state.members.find((m) => m.id === added.id);

      if (!known) {
        return next([...state.members, added]);
      }

      // A signing key for a member who had none.
      if (known.signingKey !== "" || known.publicKey !== added.publicKey || added.signingKey === "") {
        return "already a member";
      }

      return next(state.members.map((m) => (m === known ? { ...m, signingKey: added.signingKey } : m)));
    }

    case "remove": {
      const target = state.members.find((m) => m.id === e.payload);

      if (!target || target.id === actor.id) {
        return "remove of a non-member";
      }

      if (!(actor.role === "owner" || (actor.role === "admin" && target.role === "member"))) {
        return "remove not allowed";
      }

      return next(state.members.filter((m) => m !== target));
    }

    case "role": {
      const [id, role] = e.payload.split(",");
      const target = state.members.find((m) => m.id === id);

      if (actor.role !== "owner") {
        return "role not by the owner";
      }

      if (!target || target.role === "owner" || (role !== "admin" && role !== "member") || e.payload !== `${id},${role}`) {
        return "malformed role";
      }

      return next(state.members.map((m) => (m === target ? { ...m, role } : m)));
    }

    default:
      return "malformed event";
  }
}

// Checks a group's events from the start. On failure, the state before the
// first bad event, which nothing may be wrapped for.
export function verifyChain(chatId: string, events: SignedEvent[]): Verified {
  let state: ChainState | null = null;

  for (const event of events) {
    const result = apply(state, chatId, event);

    if (typeof result === "string") {
      return { ok: false, reason: result, seq: event.seq, state };
    }

    state = result;
  }

  return state ? { ok: true, state } : { ok: false, reason: "no start", seq: 0, state: null };
}
