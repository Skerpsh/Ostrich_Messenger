import { useEffect, useState, useSyncExternalStore } from "react";
import { useAuth } from "@/features/auth/auth";
import * as api from "@/api/api";
import type { Chat, GroupMember, GroupRotation, Message, WrappedGroupKey } from "@/api/api";
import { loadAttachment } from "@/features/chat/attachments";
import { cacheGet, cacheSet } from "@/platform/cache";
import {
  decryptGroupInfo,
  decryptGroupMessage,
  encryptGroupInfo,
  encryptGroupMessage,
  fromBase64,
  newGroupKey,
  newMessageId,
  publicKeyOf,
  signingKeyOf,
  unwrapGroupKey,
  wrapGroupKey,
  type GroupInfo,
} from "@/crypto/crypto";
import { makeEvent, payloads, verifyChain, type ChainMember, type ChainState, type SignedEvent } from "@/crypto/group-chain";
import { imageSource } from "@/platform/files";
import { checkPeerKey } from "@/crypto/known-keys";

// Groups on this device: their keys (one per epoch, wrapped for this user
// by whoever made it, see crypto.ts), their decrypted name and photo, the
// messages the server writes about them, and the changes members make.

export const MAX_GROUP_MEMBERS = 50;

// --- keys ---

// Unwrapped keys by chat and epoch; forgotten on logout.
const keys = new Map<string, Map<number, Uint8Array>>();
// Groups with a key wrapped by someone whose account key has changed
// since this device first saw it: not used, see loadGroupKeys().
const distrusted = new Set<string>();
const listeners = new Set<() => void>();
let version = 0;

function changed() {
  version++;

  for (const listener of listeners) {
    listener();
  }
}

const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => listeners.delete(listener);
};

export function groupKeyOf(chatId: string, epoch: number) {
  return keys.get(chatId)?.get(epoch);
}

export function clearGroupKeys() {
  keys.clear();
  chains.clear();
  startChecked.clear();
  unconfirmedOf.clear();
  signingKeySet = null;
  fetchedAt.clear();
  sharedOnce.clear();
  distrusted.clear();
  loading.clear();
  changed();
}

function addGroupKey(chatId: string, epoch: number, key: Uint8Array) {
  let epochs = keys.get(chatId);

  if (!epochs) {
    epochs = new Map();
    keys.set(chatId, epochs);
  }

  epochs.set(epoch, key);
  changed();
}

// A room's key comes with the chats list: the server keeps it (rooms are
// not end-to-end encrypted), and it never changes (epoch 0).
function addRoomKey(chat: Chat) {
  if (chat.type === "room" && chat.room_key && !groupKeyOf(chat.id, 0)) {
    addGroupKey(chat.id, 0, fromBase64(chat.room_key));
  }
}

const wrappedCacheKey = (userId: string, chatId: string) => `${userId}:group-keys:${chatId}`;

// Unwraps the keys wrapped for this user. A key counts only if whoever
// wrapped it still has the account key this device knows them by (as for
// direct chats, known-keys.ts): otherwise the server could hand out a key
// of its own and read what is written with it.
async function unwrapAll(
  chatId: string,
  wrapped: WrappedGroupKey[],
  ownId: string,
  privateKey: Uint8Array,
) {
  const ownPublicKey = publicKeyOf(privateKey);

  for (const item of wrapped) {
    if (groupKeyOf(chatId, item.epoch)) {
      continue;
    }

    if (item.wrapper_public_key !== ownPublicKey) {
      // Nobody to check the key against: the server could have made it.
      if (!item.wrapper_id) {
        continue;
      }

      if ((await checkPeerKey(ownId, item.wrapper_id, item.wrapper_public_key)) === "changed") {
        distrusted.add(chatId);
        continue;
      }
    }

    try {
      addGroupKey(
        chatId,
        item.epoch,
        unwrapGroupKey(item.wrapped_key, item.epoch, chatId, privateKey, ownId, item.wrapper_public_key),
      );
    } catch {
      // Not for this user: skipped.
    }
  }
}

const loading = new Map<string, Promise<void>>();
// When each group's keys were last fetched, and its older keys passed on.
const fetchedAt = new Map<string, number>();
const sharedOnce = new Set<string>();

// Fetched again after this, for older keys passed on meanwhile.
const REFETCH_MS = 60_000;

// Members without some of this user's keys (e.g. they joined after the
// keys were made) get them, wrapped for them, so they can read the
// group's whole history: only those the signed members prove, with the keys
// written there. Once per group and session.
async function shareOlderKeys(chatId: string, me: Me, withToken: WithToken) {
  if (sharedOnce.has(chatId)) {
    return;
  }

  sharedOnce.add(chatId);

  const signed = await signedMembers(withToken, me, chatId);
  const byId = new Map(signed.members.map((m) => [m.id, m]));
  const members = await withToken((token) => api.getMissingGroupKeys(token, chatId));
  const wrapped = members.flatMap((member) => {
    const known = byId.get(member.user_id);

    return known
      ? member.epochs.flatMap((epoch) => {
          const key = groupKeyOf(chatId, epoch);

          return key
            ? [{ user_id: known.id, epoch, wrapped_key: wrapGroupKey(key, epoch, chatId, me.privateKey, known.id, known.publicKey) }]
            : [];
        })
      : [];
  });

  if (wrapped.length > 0) {
    await withToken((token) => api.shareGroupKeys(token, chatId, signed.state.head, wrapped.slice(0, 500)));
  }
}

// Loads the group's keys: those saved on the device first (they are
// wrapped), then the server's if the current one is missing or a while
// has passed (older ones may have been passed on).
function loadGroupKeys(
  chatId: string,
  epoch: number,
  ownId: string,
  privateKey: Uint8Array,
  withToken: <T>(call: (token: string) => Promise<T>) => Promise<T>,
) {
  const running = loading.get(chatId);

  if (running) {
    return running;
  }

  const load = (async () => {
    const cached = await cacheGet<WrappedGroupKey[]>(wrappedCacheKey(ownId, chatId));

    if (cached) {
      await unwrapAll(chatId, cached, ownId, privateKey);
    }

    if (!groupKeyOf(chatId, epoch) || Date.now() - (fetchedAt.get(chatId) ?? 0) > REFETCH_MS) {
      const fetched = await withToken((token) => api.getGroupKeys(token, chatId));
      fetchedAt.set(chatId, Date.now());
      await cacheSet(wrappedCacheKey(ownId, chatId), fetched);
      await unwrapAll(chatId, fetched, ownId, privateKey);
    }

    if (groupKeyOf(chatId, epoch)) {
      shareOlderKeys(chatId, { id: ownId, privateKey }, withToken).catch(() => sharedOnce.delete(chatId));
    }
  })().finally(() => loading.delete(chatId));

  loading.set(chatId, load);

  return load;
}

// Keeps a group's keys loaded; the returned version changes whenever a key
// arrives (what was unreadable may be readable now).
export function useGroupKeys(chat: Chat | null | undefined) {
  const { state, withToken } = useAuth();
  const signedIn = state.status === "signedIn" ? state : null;
  const current = useSyncExternalStore(subscribe, () => version);

  const chatId = chat?.type === "group" ? chat.id : null;
  const epoch = chat?.key_epoch ?? 0;
  const roomChat = chat?.type === "room" ? chat : null;

  useEffect(() => {
    if (roomChat) {
      addRoomKey(roomChat);
    }
  }, [roomChat]);
  const missing = chatId !== null && !groupKeyOf(chatId, epoch);
  const privateKey = signedIn?.privateKey ?? null;
  const ownId = signedIn?.user.id ?? null;

  // Also when the current key is here: opening the group picks up older
  // keys passed on meanwhile, and passes on this user's.
  useEffect(() => {
    if (chatId && privateKey && ownId) {
      loadGroupKeys(chatId, epoch, ownId, privateKey, withToken).catch(() => {});
    }
  }, [chatId, epoch, missing, privateKey, ownId, withToken]);

  return current;
}

// Loads the keys of the given groups (the chats list shows their names).
export function useAllGroupKeys(chats: Chat[] | null) {
  const { state, withToken } = useAuth();
  const signedIn = state.status === "signedIn" ? state : null;
  const current = useSyncExternalStore(subscribe, () => version);
  const privateKey = signedIn?.privateKey ?? null;
  const ownId = signedIn?.user.id ?? null;

  useEffect(() => {
    if (!chats || !privateKey || !ownId) {
      return;
    }

    // Admins add this user with the signing key the server has: it should
    // have it as soon as the app is open.
    ensureSigningKey(withToken, { id: ownId, privateKey }).catch(() => {});

    for (const chat of chats) {
      addRoomKey(chat);

      // An admin's app signs the members of groups made before that was
      // done, without waiting for them to be opened: until then nobody can
      // make the group's next key (someone left).
      if (chat.type === "group" && chat.role !== "member" && !startChecked.has(chat.id)) {
        startChecked.add(chat.id);
        signedMembers(withToken, { id: ownId, privateKey }, chat.id).catch(() => startChecked.delete(chat.id));
      }

      if (chat.type === "group" && !groupKeyOf(chat.id, chat.key_epoch)) {
        loadGroupKeys(chat.id, chat.key_epoch, ownId, privateKey, withToken).catch(() => {});
      }
    }
  }, [chats, privateKey, ownId, withToken]);

  return current;
}

// A key of this group came from an account whose key has changed.
export const isGroupDistrusted = (chatId: string) => distrusted.has(chatId);

// --- signed members (crypto/group-chain.ts) ---

type ChainInfo =
  | { status: "ok"; state: ChainState; events: SignedEvent[] }
  | { status: "none" }
  | { status: "broken"; reason: string };

// What this device last found of each group's signed members.
const chains = new Map<string, ChainInfo>();
// Groups an admin's app checked this session (useAllGroupKeys).
const startChecked = new Set<string>();
// Members the server lists that the chain does not prove, by group.
const unconfirmedOf = new Map<string, string[]>();

type Signed = {
  state: ChainState;
  // In the chain and listed by the server, with the keys the chain holds.
  members: ChainMember[];
  // Listed by the server, not in the chain: nothing is wrapped for them.
  unconfirmed: GroupMember[];
};

let signingKeySet: Promise<unknown> | null = null;

// The server learns the account's signing key once per session (it checks
// the events with it).
export function ensureSigningKey(withToken: WithToken, me: Me) {
  signingKeySet ??= withToken((token) => api.setSigningKey(token, signingKeyOf(me.privateKey))).catch((error) => {
    signingKeySet = null;
    throw error;
  });

  return signingKeySet;
}

async function loadChain(withToken: WithToken, chatId: string): Promise<ChainInfo> {
  const events = await withToken((token) => api.getGroupEvents(token, chatId));
  let info: ChainInfo = { status: "none" };

  if (events.length > 0) {
    const result = verifyChain(chatId, events);
    info = result.ok ? { status: "ok", state: result.state, events } : { status: "broken", reason: result.reason };
  }

  chains.set(chatId, info);
  changed();

  return info;
}

// A group made before members were signed: its owner's or an admin's app
// signs who is in it now (the one time the server's list is taken as it is).
async function startChain(withToken: WithToken, me: Me, chatId: string, listed: GroupMember[]) {
  const own = listed.find((m) => m.id === me.id);

  if (!own || own.role === "member") {
    throw new api.ApiError("This group's members are not signed yet: an admin's updated app does it when they open it.", 409);
  }

  await ensureSigningKey(withToken, me);

  const members = [...listed]
    .sort((a, b) => a.joined_at.localeCompare(b.joined_at) || a.id.localeCompare(b.id))
    .map((m) => ({
      id: m.id,
      role: m.role,
      publicKey: m.public_key ?? "",
      signingKey: m.id === me.id ? signingKeyOf(me.privateKey) : (m.signing_key ?? ""),
    }));

  for (const m of members) {
    if (m.id !== me.id && (!m.publicKey || (await checkPeerKey(me.id, m.id, m.publicKey, m.signingKey || null)) === "changed")) {
      throw new api.ApiError("A member's security key has changed: compare safety codes before the group's members are signed.", 409);
    }
  }

  const event = makeEvent(null, chatId, "start", me.id, payloads.start(members), me.privateKey);

  await withToken((token) => api.postGroupEvent(token, chatId, event)).catch((error) => {
    // Someone else started it meanwhile: theirs is loaded below.
    if (!(error instanceof api.ApiError && error.status === 409)) {
      throw error;
    }
  });

  return loadChain(withToken, chatId);
}

// Members on an older app had no signing key when they were signed in; an
// admin's app gives the one their app has set since (as the server says,
// like when adding someone).
async function giveSigningKeys(withToken: WithToken, me: Me, chatId: string, info: ChainInfo & { status: "ok" }, listed: GroupMember[]) {
  const own = info.state.members.find((m) => m.id === me.id);

  if (!own || own.role === "member") {
    return info;
  }

  let current: ChainInfo = info;

  for (const m of info.state.members) {
    const now = listed.find((l) => l.id === m.id);

    if (current.status !== "ok" || m.signingKey !== "" || !now?.signing_key || now.public_key !== m.publicKey) {
      continue;
    }

    const event = makeEvent(current.state, chatId, "add", me.id, payloads.add({ ...m, signingKey: now.signing_key }), me.privateKey);
    await withToken((token) => api.postGroupEvent(token, chatId, event));
    current = await loadChain(withToken, chatId);
  }

  return current;
}

// The group's signed members as this device checks them; throws if they
// cannot be (not signed yet and this user is no admin, or a bad event).
async function signedMembers(withToken: WithToken, me: Me, chatId: string): Promise<Signed> {
  const listed = await withToken((token) => api.getGroupMembers(token, chatId));
  let info = await loadChain(withToken, chatId);

  if (info.status === "none") {
    info = await startChain(withToken, me, chatId, listed);
  }

  if (info.status === "ok") {
    info = await giveSigningKeys(withToken, me, chatId, info, listed).catch(() => info);
  }

  if (info.status !== "ok") {
    throw new api.ApiError("This group's members could not be checked: its key is not shared with anyone from this device.", 409);
  }

  const inChain = new Set(info.state.members.map((m) => m.id));
  const listedIds = new Set(listed.map((m) => m.id));
  const unconfirmed = listed.filter((m) => !inChain.has(m.id));

  unconfirmedOf.set(chatId, unconfirmed.map((m) => m.username));
  changed();

  return {
    state: info.state,
    members: info.state.members.filter((m) => listedIds.has(m.id)),
    unconfirmed,
  };
}

// Checks the group's members again (its info is open); quietly.
export function checkGroupMembers(withToken: WithToken, me: Me, chatId: string) {
  return signedMembers(withToken, me, chatId).catch(() => {});
}

// What is wrong with a group's members as this device found them, if
// anything: a chain that does not check out, members the server lists but
// no admin added, or members not signed yet.
export function groupMembersTrouble(chatId: string):
  | { kind: "broken" }
  | { kind: "unconfirmed"; usernames: string[] }
  | { kind: "unsigned" }
  | null {
  const info = chains.get(chatId);
  const unconfirmed = unconfirmedOf.get(chatId) ?? [];

  if (info?.status === "broken") {
    return { kind: "broken" };
  }

  if (unconfirmed.length > 0) {
    return { kind: "unconfirmed", usernames: unconfirmed };
  }

  return info?.status === "none" ? { kind: "unsigned" } : null;
}

// Whether a message the server wrote about a group matches the signed event
// it names (seq); null when there is nothing to check it against.
export function systemMessageConfirmed(chatId: string, content: string): boolean | null {
  const info = chains.get(chatId);
  let event: { type?: string; seq?: number; users?: { id: string }[]; user?: { id: string } };

  try {
    event = JSON.parse(content);
  } catch {
    return null;
  }

  if (event.seq === undefined || !info || info.status === "none") {
    return null;
  }

  const signed = info.status === "ok" ? info.events.find((e) => e.seq === event.seq) : undefined;

  if (!signed) {
    return false;
  }

  const [, , , , type, , payload] = signed.body.split("\n");
  const target = (event.users?.[0] ?? event.user)?.id.toLowerCase();
  const wanted: Record<string, string> = { created: "start", added: "add", removed: "remove", left: "gone", role: "role" };

  return wanted[event.type ?? ""] === type && (target === undefined || payload.startsWith(target));
}

export function useGroupMembersVersion() {
  return useSyncExternalStore(subscribe, () => version);
}

// --- name and photo ---

export function groupInfo(chat: Chat): GroupInfo | null {
  return chat.type === "group" && chat.encrypted_info
    ? decryptGroupInfo(chat.encrypted_info, (epoch) => groupKeyOf(chat.id, epoch), chat.id)
    : null;
}

export const SAVED_TITLE = "Saved messages";

// "room_03", as the server names it.
export const roomName = (number: number) => `room_${String(number).padStart(2, "0")}`;

// What a chat is called: "@user", the group's name, Saved messages.
export function chatTitle(chat: Chat) {
  if (chat.type === "saved") {
    return SAVED_TITLE;
  }

  if (chat.type === "group") {
    return groupInfo(chat)?.name ?? "Group";
  }

  if (chat.type === "room") {
    return roomName(chat.room_number ?? 0);
  }

  return `@${chat.username ?? "…"}`;
}

// The name for avatars' first letter.
export function chatName(chat: Chat) {
  if (chat.type === "saved") {
    return SAVED_TITLE;
  }

  if (chat.type === "room") {
    return roomName(chat.room_number ?? 0);
  }

  return chat.type === "group" ? (groupInfo(chat)?.name ?? "Group") : (chat.username ?? "?");
}

// The group's decrypted photo, as a URI for <Image>.
export function useGroupPhoto(photo: GroupInfo["photo"] | undefined) {
  const { withToken } = useAuth();
  const [shown, setShown] = useState<{ id: string; uri: string } | null>(null);
  // Decrypted again on every render: the effect goes by the photo itself.
  const id = photo?.id;
  const key = photo?.key;
  const mime = photo?.mime;
  const hash = photo?.hash;

  useEffect(() => {
    if (!id || !key || !mime) {
      return;
    }

    let current = true;
    let uri: string | null = null;

    withToken((token) => loadAttachment(token, { id, key, hash, mime, name: "photo", size: 0 })).then(
      (bytes) => {
        if (current) {
          uri = imageSource(bytes, mime);
          setShown({ id, uri });
        }
      },
      () => {},
    );

    return () => {
      current = false;

      if (uri?.startsWith("blob:")) {
        URL.revokeObjectURL(uri);
      }
    };
  }, [id, key, hash, mime, withToken]);

  return id && shown?.id === id ? shown.uri : null;
}

// --- system messages ---

type SystemUser = { id: string; username: string };

type SystemEvent =
  | { type: "created" }
  | { type: "added"; users: SystemUser[] }
  | { type: "removed"; users: SystemUser[] }
  | { type: "left" }
  | { type: "role"; user: SystemUser; role: "admin" | "member" }
  | { type: "info" }
  | { type: "owner"; user: SystemUser };

// What a message the server wrote about a group says, e.g. "@ann added
// @bob".
export function systemText(
  message: Pick<Message, "chat_id" | "sender_id" | "sender_username" | "content">,
  ownId: string | null,
) {
  const text = describeSystem(message, ownId);

  // The server wrote it: said so when the signed members disagree.
  return systemMessageConfirmed(message.chat_id, message.content) === false ? `${text} (not signed by an admin)` : text;
}

function describeSystem(message: Pick<Message, "sender_id" | "sender_username" | "content">, ownId: string | null) {
  const name = (user: SystemUser) => (user.id === ownId ? "you" : `@${user.username}`);
  const actor = message.sender_id === ownId ? "You" : `@${message.sender_username}`;

  let event: SystemEvent;

  try {
    event = JSON.parse(message.content);
  } catch {
    return "Group changed";
  }

  switch (event.type) {
    case "created":
      return `${actor} created the group`;
    case "added":
      return `${actor} added ${event.users.map(name).join(", ")}`;
    case "removed":
      return `${actor} removed ${event.users.map(name).join(", ")}`;
    case "left":
      return `${actor} left the group`;
    case "role":
      return event.role === "admin"
        ? `${actor} made ${name(event.user)} an admin`
        : `${actor} made ${name(event.user)} a member`;
    case "info":
      return `${actor} changed the group's name or photo`;
    case "owner": {
      const owner = name(event.user);
      return `${owner.charAt(0).toUpperCase()}${owner.slice(1)} ${event.user.id === ownId ? "are" : "is"} now the owner`;
    }
    default:
      return "Group changed";
  }
}

// --- changes ---

type WithToken = <T>(call: (token: string) => Promise<T>) => Promise<T>;

type Me = { id: string; privateKey: Uint8Array };

// Members whose key cannot be wrapped for: not set up yet.
function withKeys<T extends { public_key: string | null }>(users: T[]) {
  const missing = users.filter((u) => !u.public_key);

  if (missing.length > 0) {
    throw new api.ApiError(
      "Some of these users have not set up end-to-end encryption yet: they need to open the updated Ostrich once.",
      400,
    );
  }

  return users as (T & { public_key: string })[];
}

// Creates a group with these members (found by @username); returns its id.
// Who is in it is signed from the start (crypto/group-chain.ts).
export async function createGroup(
  withToken: WithToken,
  me: Me,
  name: string,
  members: api.FoundUser[],
) {
  await ensureSigningKey(withToken, me);

  const id = newMessageId();
  const key = newGroupKey();
  const everyone: ChainMember[] = [
    { id: me.id, role: "owner", publicKey: publicKeyOf(me.privateKey), signingKey: signingKeyOf(me.privateKey) },
    ...withKeys(members).map((m) => ({
      id: m.id,
      role: "member" as const,
      publicKey: m.public_key,
      signingKey: m.signing_key ?? "",
    })),
  ];

  await withToken((token) =>
    api.createGroup(token, {
      id,
      encrypted_info: encryptGroupInfo({ name }, key, 1, id),
      keys: everyone.map((member) => ({
        user_id: member.id,
        wrapped_key: wrapGroupKey(key, 1, id, me.privateKey, member.id, member.publicKey),
      })),
      event: makeEvent(null, id, "start", me.id, payloads.start(everyone), me.privateKey),
    }),
  );

  addGroupKey(id, 1, key);

  return id;
}

// A new key for the group, wrapped for `members` (signed ones, with the
// keys the chain holds), with the info encrypted with it.
function rotation(chat: Chat, me: Me, members: ChainMember[], info: GroupInfo): {
  rotation: GroupRotation;
  key: Uint8Array;
} {
  const epoch = chat.key_epoch + 1;
  const key = newGroupKey();

  return {
    key,
    rotation: {
      epoch,
      encrypted_info: encryptGroupInfo(info, key, epoch, chat.id),
      keys: members.map((member) => ({
        user_id: member.id,
        wrapped_key: wrapGroupKey(key, epoch, chat.id, me.privateKey, member.id, member.publicKey),
      })),
    },
  };
}

function currentInfo(chat: Chat) {
  const info = groupInfo(chat);

  if (!info) {
    throw new api.ApiError("The group's key has not loaded yet", 409);
  }

  return info;
}

// A new key goes to every member the server lists: refused while some of
// them are not signed (it would go to them too).
function everyoneSigned(signed: Signed) {
  if (signed.unconfirmed.length > 0) {
    throw new api.ApiError(
      `${signed.unconfirmed.map((m) => `@${m.username}`).join(", ")} ${signed.unconfirmed.length === 1 ? "is" : "are"} listed in this group, but no admin added them: the group's key is not shared with them.`,
      409,
    );
  }
}

// Makes the group's next key (someone left, or an admin wants a new one).
export async function rotateGroupKey(withToken: WithToken, me: Me, chat: Chat) {
  const info = currentInfo(chat);
  const signed = await signedMembers(withToken, me, chat.id);
  everyoneSigned(signed);
  const next = rotation(chat, me, signed.members, info);

  await withToken((token) => api.rotateGroupKey(token, chat.id, { ...next.rotation, head: signed.state.head }));
  addGroupKey(chat.id, next.rotation.epoch, next.key);
}

export async function addGroupMember(withToken: WithToken, me: Me, chat: Chat, user: api.FoundUser) {
  const key = groupKeyOf(chat.id, chat.key_epoch);
  const [member] = withKeys([user]);

  if (!key) {
    throw new api.ApiError("The group's key has not loaded yet", 409);
  }

  // The keys this device knows them by, if it does: the chain will hold them.
  if ((await checkPeerKey(me.id, member.id, member.public_key, member.signing_key)) === "changed") {
    throw new api.ApiError(`@${member.username}'s security key has changed: compare safety codes first.`, 409);
  }

  const signed = await signedMembers(withToken, me, chat.id);
  const event = makeEvent(
    signed.state,
    chat.id,
    "add",
    me.id,
    payloads.add({ id: member.id, publicKey: member.public_key, signingKey: member.signing_key ?? "" }),
    me.privateKey,
  );

  await withToken((token) =>
    api.addGroupMember(token, chat.id, {
      user_id: member.id,
      epoch: chat.key_epoch,
      wrapped_key: wrapGroupKey(key, chat.key_epoch, chat.id, me.privateKey, member.id, member.public_key),
      event,
    }),
  );
}

// Removes a member; the others get the next key right away, so the
// removed member cannot read what follows.
export async function removeGroupMember(withToken: WithToken, me: Me, chat: Chat, userId: string) {
  const info = currentInfo(chat);
  const signed = await signedMembers(withToken, me, chat.id);
  everyoneSigned(signed);
  const next = rotation(
    chat,
    me,
    signed.members.filter((m) => m.id !== userId),
    info,
  );
  const event = makeEvent(signed.state, chat.id, "remove", me.id, payloads.remove(userId), me.privateKey);

  await withToken((token) => api.removeGroupMember(token, chat.id, userId, { ...next.rotation, event }));
  addGroupKey(chat.id, next.rotation.epoch, next.key);
}

// Makes a member an admin or a member again (the owner).
export async function setMemberRole(withToken: WithToken, me: Me, chat: Chat, userId: string, role: "admin" | "member") {
  const signed = await signedMembers(withToken, me, chat.id);
  const event = makeEvent(signed.state, chat.id, "role", me.id, payloads.role(userId, role), me.privateKey);

  await withToken((token) => api.setGroupRole(token, chat.id, userId, role, event));
}

export function leaveGroup(withToken: WithToken, me: Me, chat: Chat) {
  return withToken((token) => api.removeGroupMember(token, chat.id, me.id));
}

// Renames the group or changes its photo (photo: a new one, null to
// remove, undefined to keep).
export async function saveGroupInfo(
  withToken: WithToken,
  chat: Chat,
  name: string,
  photo?: GroupInfo["photo"] | null,
) {
  const key = groupKeyOf(chat.id, chat.key_epoch);
  const info = currentInfo(chat);

  if (!key) {
    throw new api.ApiError("The group's key has not loaded yet", 409);
  }

  const next: GroupInfo = { name, ...(photo === undefined ? info.photo && { photo: info.photo } : photo && { photo }) };

  await withToken((token) =>
    api.setGroupInfo(token, chat.id, {
      encrypted_info: encryptGroupInfo(next, key, chat.key_epoch, chat.id),
      ...(photo === undefined ? {} : { photo_id: photo?.id ?? null }),
    }),
  );
}

// A message the server refused because the group's key changed (or has
// to change: someone left) since it was encrypted: makes the new key if
// needed and encrypts the message again with it. Returns the new content.
export async function reencryptForGroup(
  withToken: WithToken,
  me: Me,
  message: { id: string; chatId: string; content: string },
) {
  const ref = { id: message.id, sender_id: me.id };
  const old = decryptGroupMessage(
    { ...ref, content: message.content },
    (epoch) => groupKeyOf(message.chatId, epoch),
    message.chatId,
  );

  if (old.status !== "ok") {
    throw new api.ApiError("This message can no longer be sent", 400);
  }

  const chats = await withToken(api.getChats);
  let chat = chats.find((c) => c.id === message.chatId);

  if (!chat || chat.type !== "group") {
    throw new api.ApiError("You are no longer in this group", 403);
  }

  const fetched = await withToken((token) => api.getGroupKeys(token, chat!.id));
  await cacheSet(wrappedCacheKey(me.id, chat.id), fetched);
  await unwrapAll(chat.id, fetched, me.id, me.privateKey);

  if (chat.rotation_needed) {
    await rotateGroupKey(withToken, me, chat);
    chat = { ...chat, key_epoch: chat.key_epoch + 1, rotation_needed: false };
  }

  const key = groupKeyOf(chat.id, chat.key_epoch);

  if (!key) {
    throw new api.ApiError("The group's key cannot be read", 409);
  }

  return encryptGroupMessage(old.text, ref, key, chat.key_epoch, chat.id);
}
