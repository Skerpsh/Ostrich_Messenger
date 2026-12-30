// End-to-end encryption. The CLI (apps/cli/crypto.go) implements the same
// scheme; keep them in step (crypto.test.ts and apps/cli/crypto_test.go check
// both against shared/test-vectors/crypto-vectors.json).
//
// OstrichID: 20 random symbols from OSTRICH_ID_ALPHABET, generated on the
// client and shown to the user once. It never reaches the server.
//
// From the normalized ID (no dashes, upper case), with HKDF-SHA256 and
// salt "ostrich/v1":
//   auth key  = HKDF(id, info "auth", 32)      → sent as hex at login; the
//               server keeps its SHA-256
//   wrap key  = HKDF(id, info "key-wrap", 32)  → encrypts the private key
//
// Account keys: a random X25519 key pair. The server stores the public key
// and the private key encrypted with the wrap key:
//   encrypted_private_key = base64(nonce(24) ‖ XChaCha20-Poly1305(
//                             wrap key, nonce, private key, aad "ostrich/v1 private-key"))
// so every device that knows the OstrichID gets the private key.
//
// Chats: both members derive the same key
//   chat key = HKDF(X25519(own private, other's public), salt chat id,
//                   info "ostrich/v1 chat", 32)
// Messages: "e2:" + base64(nonce(24) ‖ XChaCha20-Poly1305(chat key, nonce,
//                   UTF-8 text, aad))
//   aad = "ostrich/v2 message" 0 chat id 0 sender id 0 message id
// The client chooses the message id, so the server can neither move a
// message to another sender or message nor send it again as a new one.
// "e1:" messages (older clients) use aad = chat id only.
//
// Attachments: each file is encrypted with its own random key,
//   base64(nonce(24) ‖ XChaCha20-Poly1305(file key, nonce, file,
//   aad "ostrich/v1 attachment")),
// uploaded under an id the client chooses; the key travels inside the
// message (payload.ts), so the server stores only ciphertext. Next to the
// key the message carries hex(SHA-256) of exactly the uploaded bytes,
// checked on download before decrypting: whoever serves the file (the
// server today, volunteer nests later) cannot swap it unnoticed. Files of
// older messages carry no hash and open as before.
//
// Groups: messages are encrypted with a group key; a new key ("epoch")
// is made when a member leaves or is removed. Whoever makes a key wraps it
// for every member:
//   wrap key = HKDF(X25519(own private, member's public), salt chat id,
//                   info "ostrich/v1 group key-wrap", 32)
//   wrapped  = base64(nonce(24) ‖ XChaCha20-Poly1305(wrap key, nonce,
//              group key, aad "ostrich/v1 group key" 0 chat 0 epoch 0 member))
//   messages = "e3:" epoch ":" base64(nonce(24) ‖ XChaCha20-Poly1305(group
//              key, nonce, text, aad "ostrich/v3 group message" 0 chat 0
//              sender 0 message 0 epoch))
//   info     = "i1:" epoch ":" … the group's name and photo (JSON), aad
//              "ostrich/v1 group info" 0 chat 0 epoch
// The server keeps the wrapped keys and has no group key: keys are wrapped
// only for members the signed chain proves (group-chain.ts). Members
// share the key, so within a group a member (with the server's help)
// could pass a message off as another member's; outsiders and the server
// cannot read or forge anything.
//
// Safety code: both members compute the same 40 digits from the two
// public keys; if they match on both devices, the server has not swapped
// the keys (see safetyCode()).
//
// Linking a device (QR code, backend routes/device-links.ts): the new
// device shows a one-time X25519 public key; the logged-in device answers
// with its own one-time key and
//   sealed = base64(nonce(24) ‖ XChaCha20-Poly1305(HKDF(X25519(…), salt
//            link id, info "ostrich/v1 device link", 32), nonce,
//            account private key, aad "ostrich/v1 device link" 0 link id))
// The key comes from the scanned QR code, not from the server.
//
// Calls (features/calls/calls.ts): the devices' signals (the offer, the answer,
// network candidates) are encrypted like messages, with a key of their own:
//   call key = HKDF(X25519(own private, other's public), salt chat id,
//              info "ostrich/v1 call", 32)
//   signal   = "c1:" + base64(nonce(24) ‖ XChaCha20-Poly1305(call key, nonce,
//              JSON, aad "ostrich/v1 call signal" 0 chat 0 call 0 sender))
// The offer and the answer carry the fingerprints of the certificates the
// call's audio is encrypted with (WebRTC's DTLS-SRTP), so the server cannot
// put itself in the middle of a call without swapping the account keys,
// which the safety code and the call's handshake (features/calls/handshake.ts) show.
//
// Settings synced between the user's devices (lib/settings-sync.ts),
// encrypted with a key only the account's private key gives:
//   settings key = HKDF(private key, salt user id, info "ostrich/v1 settings", 32)
//   settings     = "s1:" + base64(nonce(24) ‖ XChaCha20-Poly1305(settings
//                  key, nonce, JSON, aad "ostrich/v1 settings" 0 user id))
//
// The OstrichID is ~99 random bits, so a fast KDF is enough: it cannot be
// guessed from the auth key or from anything the server stores.

import { xchacha20poly1305 } from "@noble/ciphers/chacha.js";
import { ed25519, x25519 } from "@noble/curves/ed25519.js";
import { hkdf } from "@noble/hashes/hkdf.js";
import { sha256 } from "@noble/hashes/sha2.js";

const ALPHABET = "23456789ABCDEFGHJKMNPQRSTUVWXYZ";
const ID_LENGTH = 20;
const SALT = utf8("ostrich/v1");
const PRIVATE_KEY_AAD = utf8("ostrich/v1 private-key");
const CHAT_INFO = utf8("ostrich/v1 chat");
const SAFETY_INFO = utf8("ostrich/v1 safety");
const SAFETY_INFO_V2 = utf8("ostrich/v2 safety");
const SIGNING_INFO = utf8("ostrich/v1 signing");
const ATTACHMENT_AAD = utf8("ostrich/v1 attachment");
const GROUP_WRAP_INFO = utf8("ostrich/v1 group key-wrap");
const LINK_INFO = "ostrich/v1 device link";
const CALL_INFO = utf8("ostrich/v1 call");
const SETTINGS_INFO = "ostrich/v1 settings";
const PREFIX_SETTINGS = "s1:";
const PREFIX_CALL = "c1:";
const PREFIX_GROUP = "e3:";
const PREFIX_INFO = "i1:";
const MESSAGE_AAD = "ostrich/v2 message";
const PREFIX_V1 = "e1:";
const PREFIX_V2 = "e2:";

function utf8(text: string) {
  return new TextEncoder().encode(text);
}

// The apps install crypto.getRandomValues (crypto-polyfill.ts); browsers
// and Node have it.
export function randomBytes(length: number) {
  const bytes = new Uint8Array(length);
  globalThis.crypto.getRandomValues(bytes);
  return bytes;
}

export function toHex(bytes: Uint8Array) {
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
}

const BASE64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

export function toBase64(bytes: Uint8Array) {
  let out = "";

  for (let i = 0; i < bytes.length; i += 3) {
    const n = (bytes[i] << 16) | ((bytes[i + 1] ?? 0) << 8) | (bytes[i + 2] ?? 0);
    out += BASE64[(n >> 18) & 63] + BASE64[(n >> 12) & 63];
    out += i + 1 < bytes.length ? BASE64[(n >> 6) & 63] : "=";
    out += i + 2 < bytes.length ? BASE64[n & 63] : "=";
  }

  return out;
}

export function fromBase64(text: string) {
  const clean = text.replace(/=+$/, "");
  const out = new Uint8Array(Math.floor((clean.length * 3) / 4));
  let bits = 0;
  let value = 0;
  let index = 0;

  for (const char of clean) {
    const digit = BASE64.indexOf(char);

    if (digit < 0) {
      throw new Error("invalid base64");
    }

    value = (value << 6) | digit;
    bits += 6;

    if (bits >= 8) {
      bits -= 8;
      out[index++] = (value >> bits) & 255;
    }
  }

  return out;
}

// --- OstrichID ---

export function generateOstrichId(): string {
  // Rejection sampling: 31 symbols, so values ≥ 248 would bias the choice.
  let id = "";

  while (id.length < ID_LENGTH) {
    for (const byte of randomBytes(32)) {
      if (byte < 248 && id.length < ID_LENGTH) {
        id += ALPHABET[byte % ALPHABET.length];
      }
    }
  }

  return id;
}

// "K7QM-3XRA-9TPW-H2DC-M8VN"
export function formatOstrichId(id: string) {
  return id.match(/.{1,4}/g)!.join("-");
}

// The canonical form of a typed ID, or null if it cannot be valid.
export function normalizeOstrichId(input: string): string | null {
  const id = input.replace(/[\s-]/g, "").toUpperCase();

  if (id.length !== ID_LENGTH || [...id].some((c) => !ALPHABET.includes(c))) {
    return null;
  }

  return id;
}

// --- account keys ---

export type DerivedKeys = {
  // Sent at login, hex.
  authKey: string;
  // Encrypts the private key; never leaves the device.
  wrapKey: Uint8Array;
};

export function deriveFromOstrichId(normalizedId: string): DerivedKeys {
  const ikm = utf8(normalizedId);

  return {
    authKey: toHex(hkdf(sha256, ikm, SALT, utf8("auth"), 32)),
    wrapKey: hkdf(sha256, ikm, SALT, utf8("key-wrap"), 32),
  };
}

// What the server stores for an account (see backend keyMaterialSchema).
export type KeyMaterial = {
  auth_key: string;
  public_key: string;
  encrypted_private_key: string;
};

// A new key pair for the account, the private key encrypted for storage.
export function createAccountKeys(derived: DerivedKeys): {
  material: KeyMaterial;
  privateKey: Uint8Array;
} {
  const privateKey = randomBytes(32);

  return { privateKey, material: wrapAccountKey(derived, privateKey) };
}

// The account's private key encrypted for storage with what an OstrichID
// derives (a new ID keeps the key pair).
export function wrapAccountKey(derived: DerivedKeys, privateKey: Uint8Array): KeyMaterial {
  const nonce = randomBytes(24);
  const sealed = xchacha20poly1305(derived.wrapKey, nonce, PRIVATE_KEY_AAD).encrypt(
    privateKey,
  );

  return {
    auth_key: derived.authKey,
    public_key: publicKeyOf(privateKey),
    encrypted_private_key: toBase64(concat(nonce, sealed)),
  };
}

// The account's private key; throws if the OstrichID is wrong.
export function openPrivateKey(
  derived: DerivedKeys,
  encryptedPrivateKey: string,
): Uint8Array {
  const data = fromBase64(encryptedPrivateKey);

  return xchacha20poly1305(
    derived.wrapKey,
    data.subarray(0, 24),
    PRIVATE_KEY_AAD,
  ).decrypt(data.subarray(24));
}

// base64 of the public key that belongs to a private key.
export function publicKeyOf(privateKey: Uint8Array) {
  return toBase64(x25519.getPublicKey(privateKey));
}

// --- signing ---

// The account's Ed25519 key, made from its private key (so every device has
// it): it signs the changes to a group's members (group-chain.ts).
function signingSeed(privateKey: Uint8Array) {
  return hkdf(sha256, privateKey, new Uint8Array(0), SIGNING_INFO, 32);
}

// base64 of the account's signing public key.
export function signingKeyOf(privateKey: Uint8Array) {
  return toBase64(ed25519.getPublicKey(signingSeed(privateKey)));
}

export function sign(privateKey: Uint8Array, data: Uint8Array) {
  return toBase64(ed25519.sign(data, signingSeed(privateKey)));
}

export function signatureValid(signingKey: string, data: Uint8Array, signature: string) {
  try {
    return ed25519.verify(fromBase64(signature), data, fromBase64(signingKey));
  } catch {
    return false;
  }
}

// --- linking a device ---

// The new device's one-time key pair; the public key goes in its QR code.
export function newLinkKeys() {
  const privateKey = randomBytes(32);
  return { privateKey, publicKey: publicKeyOf(privateKey) };
}

function linkKey(ownPrivate: Uint8Array, otherPublic: string, linkId: string) {
  const shared = x25519.getSharedSecret(ownPrivate, fromBase64(otherPublic));
  return hkdf(sha256, shared, utf8(linkId), utf8(LINK_INFO), 32);
}

// The logged-in device: the account's private key, sealed for the new
// device's public key (from its QR code).
export function sealForLink(accountPrivate: Uint8Array, linkPublic: string, linkId: string) {
  const own = randomBytes(32);
  const nonce = randomBytes(24);
  const sealed = xchacha20poly1305(linkKey(own, linkPublic, linkId), nonce, utf8(`${LINK_INFO}\0${linkId}`)).encrypt(
    accountPrivate,
  );

  return { sealed: toBase64(concat(nonce, sealed)), publicKey: publicKeyOf(own) };
}

// The new device: the account's private key; throws if it was not sealed
// for this device.
export function openLinkSeal(linkPrivate: Uint8Array, sealerPublic: string, sealed: string, linkId: string) {
  const data = fromBase64(sealed);

  return xchacha20poly1305(
    linkKey(linkPrivate, sealerPublic, linkId),
    data.subarray(0, 24),
    utf8(`${LINK_INFO}\0${linkId}`),
  ).decrypt(data.subarray(24));
}

// --- safety code ---

// 40 digits in 8 groups, the same for both members of a chat: SHA-256 of
// the two public keys (in a fixed order), each 4 bytes taken mod 100000.
export function safetyCode(publicKeyA: string, publicKeyB: string): string[] {
  const [first, second] = [publicKeyA, publicKeyB].sort();
  const hash = sha256(concat(SAFETY_INFO, concat(fromBase64(first), fromBase64(second))));
  const view = new DataView(hash.buffer, hash.byteOffset, hash.byteLength);
  const groups: string[] = [];

  for (let i = 0; i < 8; i++) {
    groups.push(String(view.getUint32(i * 4) % 100000).padStart(5, "0"));
  }

  return groups;
}

// The same with both keys of each (encryption and signing): comparing it
// also shows that the server has not swapped the signing keys.
export function safetyCodeV2(
  a: { publicKey: string; signingKey: string },
  b: { publicKey: string; signingKey: string },
): string[] {
  const [first, second] = [a, b].sort((x, y) => (x.publicKey < y.publicKey ? -1 : x.publicKey > y.publicKey ? 1 : 0));
  const keys = [first.publicKey, first.signingKey, second.publicKey, second.signingKey].map(fromBase64);
  const hash = sha256(keys.reduce(concat, SAFETY_INFO_V2));
  const view = new DataView(hash.buffer, hash.byteOffset, hash.byteLength);
  const groups: string[] = [];

  for (let i = 0; i < 8; i++) {
    groups.push(String(view.getUint32(i * 4) % 100000).padStart(5, "0"));
  }

  return groups;
}

// The code to compare with someone: over both keys of each once they both
// have a signing key, else over the public keys alone.
export function safetyCodeWith(ownPrivate: Uint8Array, peerPublic: string, peerSigning?: string | null) {
  return peerSigning
    ? safetyCodeV2(
        { publicKey: publicKeyOf(ownPrivate), signingKey: signingKeyOf(ownPrivate) },
        { publicKey: peerPublic, signingKey: peerSigning },
      )
    : safetyCode(publicKeyOf(ownPrivate), peerPublic);
}

// --- messages ---

// Chat keys by own private key, peer key and chat; forgotten on logout.
const chatKeys = new Map<string, Uint8Array>();

export function clearChatKeys() {
  chatKeys.clear();
}

function chatKey(privateKey: Uint8Array, peerPublicKey: string, chatId: string) {
  const cacheKey = `${toHex(privateKey.subarray(0, 8))}:${chatId}:${peerPublicKey}`;
  let key = chatKeys.get(cacheKey);

  if (!key) {
    const shared = x25519.getSharedSecret(privateKey, fromBase64(peerPublicKey));
    key = hkdf(sha256, shared, utf8(chatId), CHAT_INFO, 32);
    chatKeys.set(cacheKey, key);
  }

  return key;
}

function messageAad(chatId: string, senderId: string, messageId: string) {
  return utf8(`${MESSAGE_AAD}\0${chatId}\0${senderId}\0${messageId}`);
}

// A random UUID (v4) for a new message: the encryption is bound to it.
export function newMessageId() {
  const bytes = randomBytes(16);
  bytes[6] = (bytes[6] & 0x0f) | 0x40;
  bytes[8] = (bytes[8] & 0x3f) | 0x80;
  const hex = toHex(bytes);

  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

// Who wrote a message and its id: the encryption is bound to both.
export type MessageRef = {
  id: string;
  sender_id: string;
};

export function encryptMessage(
  text: string,
  message: MessageRef,
  privateKey: Uint8Array,
  peerPublicKey: string,
  chatId: string,
): string {
  const nonce = randomBytes(24);
  const sealed = xchacha20poly1305(
    chatKey(privateKey, peerPublicKey, chatId),
    nonce,
    messageAad(chatId, message.sender_id, message.id),
  ).encrypt(utf8(text));

  return PREFIX_V2 + toBase64(concat(nonce, sealed));
}

// An "e1" message (older clients): bound to the chat only, so the server
// could have moved it to another sender or sent it again.
export function isLegacyMessage(content: string) {
  return content.startsWith(PREFIX_V1);
}

// ok: decrypted; plain: not encrypted at all (from before end-to-end
// encryption, or put there by the server); error: cannot be decrypted.
export type Decrypted = {
  status: "ok" | "plain" | "error";
  text: string;
};

const UNREADABLE = "Can't decrypt this message";

export function decryptMessage(
  message: MessageRef & { content: string },
  privateKey: Uint8Array | null,
  peerPublicKey: string | null,
  chatId: string,
): Decrypted {
  const { content } = message;
  const v2 = content.startsWith(PREFIX_V2);

  if (!v2 && !content.startsWith(PREFIX_V1)) {
    return { status: "plain", text: content };
  }

  if (!privateKey || !peerPublicKey) {
    return { status: "error", text: UNREADABLE };
  }

  try {
    const data = fromBase64(content.slice(PREFIX_V2.length));
    const plain = xchacha20poly1305(
      chatKey(privateKey, peerPublicKey, chatId),
      data.subarray(0, 24),
      v2 ? messageAad(chatId, message.sender_id, message.id) : utf8(chatId),
    ).decrypt(data.subarray(24));

    return { status: "ok", text: new TextDecoder().decode(plain) };
  } catch {
    return { status: "error", text: UNREADABLE };
  }
}

// --- calls ---

// What a call's signal is bound to: the server can neither move it to
// another call nor send it back to the device that sent it.
export type CallRef = {
  chatId: string;
  callId: string;
  senderId: string;
};

function callAad({ chatId, callId, senderId }: CallRef) {
  return utf8(`ostrich/v1 call signal\0${chatId}\0${callId}\0${senderId}`);
}

function callKey(privateKey: Uint8Array, peerPublicKey: string, chatId: string) {
  const shared = x25519.getSharedSecret(privateKey, fromBase64(peerPublicKey));
  return hkdf(sha256, shared, utf8(chatId), CALL_INFO, 32);
}

export function encryptCallSignal(
  value: unknown,
  ref: CallRef,
  privateKey: Uint8Array,
  peerPublicKey: string,
): string {
  const nonce = randomBytes(24);
  const sealed = xchacha20poly1305(callKey(privateKey, peerPublicKey, ref.chatId), nonce, callAad(ref)).encrypt(
    utf8(JSON.stringify(value)),
  );

  return PREFIX_CALL + toBase64(concat(nonce, sealed));
}

// The signal, or null if it is not one sent for this call by `senderId`.
export function decryptCallSignal(
  data: string,
  ref: CallRef,
  privateKey: Uint8Array,
  peerPublicKey: string,
): unknown {
  if (!data.startsWith(PREFIX_CALL)) {
    return null;
  }

  try {
    const bytes = fromBase64(data.slice(PREFIX_CALL.length));
    const plain = xchacha20poly1305(
      callKey(privateKey, peerPublicKey, ref.chatId),
      bytes.subarray(0, 24),
      callAad(ref),
    ).decrypt(bytes.subarray(24));

    return JSON.parse(new TextDecoder().decode(plain));
  } catch {
    return null;
  }
}

// --- attachments ---

// Encrypts a file with a new key: the sealed bytes to upload and the key
// (base64) for the message.
export function encryptAttachment(data: Uint8Array): { key: string; sealed: Uint8Array } {
  const key = randomBytes(32);
  const nonce = randomBytes(24);
  const sealed = xchacha20poly1305(key, nonce, ATTACHMENT_AAD).encrypt(data);

  return { key: toBase64(key), sealed: concat(nonce, sealed) };
}

// Decrypts a downloaded file; throws if it is not the file of that key.
export function decryptAttachment(sealed: Uint8Array, key: string): Uint8Array {
  return xchacha20poly1305(fromBase64(key), sealed.subarray(0, 24), ATTACHMENT_AAD).decrypt(
    sealed.subarray(24),
  );
}

// The hash of an encrypted file as it is uploaded: hex(SHA-256(sealed)).
export function attachmentHash(sealed: Uint8Array): string {
  return toHex(sha256(sealed));
}

const HASH_RE = /^[0-9a-f]{64}$/;

export const isAttachmentHash = (value: unknown): value is string =>
  typeof value === "string" && HASH_RE.test(value);

// Whether downloaded bytes are the file the message names; a file named
// without a hash (an older message) always passes.
export function matchesAttachmentHash(sealed: Uint8Array, hash: string | undefined) {
  return hash === undefined || attachmentHash(sealed) === hash;
}

// --- settings ---

function settingsKey(privateKey: Uint8Array, userId: string) {
  return hkdf(sha256, privateKey, utf8(userId), utf8(SETTINGS_INFO), 32);
}

const settingsAad = (userId: string) => utf8(`${SETTINGS_INFO}\0${userId}`);

export function encryptSettings(json: string, privateKey: Uint8Array, userId: string): string {
  const nonce = randomBytes(24);
  const sealed = xchacha20poly1305(settingsKey(privateKey, userId), nonce, settingsAad(userId)).encrypt(
    utf8(json),
  );

  return PREFIX_SETTINGS + toBase64(concat(nonce, sealed));
}

// Throws if the settings were not encrypted by this account for this user.
export function decryptSettings(encrypted: string, privateKey: Uint8Array, userId: string): string {
  if (!encrypted.startsWith(PREFIX_SETTINGS)) {
    throw new Error("Unknown settings format");
  }

  const data = fromBase64(encrypted.slice(PREFIX_SETTINGS.length));
  const plain = xchacha20poly1305(settingsKey(privateKey, userId), data.subarray(0, 24), settingsAad(userId)).decrypt(
    data.subarray(24),
  );

  return new TextDecoder().decode(plain);
}

// --- groups ---

export function newGroupKey() {
  return randomBytes(32);
}

function groupWrapKey(privateKey: Uint8Array, otherPublicKey: string, chatId: string) {
  const shared = x25519.getSharedSecret(privateKey, fromBase64(otherPublicKey));
  return hkdf(sha256, shared, utf8(chatId), GROUP_WRAP_INFO, 32);
}

function groupKeyAad(chatId: string, epoch: number, memberId: string) {
  return utf8(`ostrich/v1 group key\0${chatId}\0${epoch}\0${memberId}`);
}

// Wraps a group key for a member (with their public key).
export function wrapGroupKey(
  groupKey: Uint8Array,
  epoch: number,
  chatId: string,
  privateKey: Uint8Array,
  memberId: string,
  memberPublicKey: string,
): string {
  const nonce = randomBytes(24);
  const sealed = xchacha20poly1305(
    groupWrapKey(privateKey, memberPublicKey, chatId),
    nonce,
    groupKeyAad(chatId, epoch, memberId),
  ).encrypt(groupKey);

  return toBase64(concat(nonce, sealed));
}

// Unwraps the group key wrapped for this user by `wrapperPublicKey`'s
// owner; throws if it is not.
export function unwrapGroupKey(
  wrapped: string,
  epoch: number,
  chatId: string,
  privateKey: Uint8Array,
  ownId: string,
  wrapperPublicKey: string,
): Uint8Array {
  const data = fromBase64(wrapped);

  return xchacha20poly1305(
    groupWrapKey(privateKey, wrapperPublicKey, chatId),
    data.subarray(0, 24),
    groupKeyAad(chatId, epoch, ownId),
  ).decrypt(data.subarray(24));
}

function groupMessageAad(chatId: string, message: MessageRef, epoch: number) {
  return utf8(
    `ostrich/v3 group message\0${chatId}\0${message.sender_id}\0${message.id}\0${epoch}`,
  );
}

export function encryptGroupMessage(
  text: string,
  message: MessageRef,
  groupKey: Uint8Array,
  epoch: number,
  chatId: string,
): string {
  const nonce = randomBytes(24);
  const sealed = xchacha20poly1305(groupKey, nonce, groupMessageAad(chatId, message, epoch)).encrypt(
    utf8(text),
  );

  return `${PREFIX_GROUP}${epoch}:${toBase64(concat(nonce, sealed))}`;
}

// "e3:<epoch>:…" / "i1:<epoch>:…" → the epoch and the sealed bytes.
function splitEpoch(content: string, prefix: string) {
  const match = new RegExp(`^${prefix}(\\d{1,9}):([A-Za-z0-9+/]+={0,2})$`).exec(content);

  return match ? { epoch: Number(match[1]), data: fromBase64(match[2]) } : null;
}

// The epoch of a group message, or null for other messages.
export function groupMessageEpoch(content: string) {
  return splitEpoch(content, PREFIX_GROUP)?.epoch ?? null;
}

export function isGroupMessage(content: string) {
  return content.startsWith(PREFIX_GROUP);
}

export function decryptGroupMessage(
  message: MessageRef & { content: string },
  keyOf: (epoch: number) => Uint8Array | undefined,
  chatId: string,
): Decrypted {
  const parts = splitEpoch(message.content, PREFIX_GROUP);
  const key = parts && keyOf(parts.epoch);

  if (!parts || !key) {
    return { status: "error", text: UNREADABLE };
  }

  try {
    const plain = xchacha20poly1305(
      key,
      parts.data.subarray(0, 24),
      groupMessageAad(chatId, message, parts.epoch),
    ).decrypt(parts.data.subarray(24));

    return { status: "ok", text: new TextDecoder().decode(plain) };
  } catch {
    return { status: "error", text: UNREADABLE };
  }
}

// What a group's members see of it; the server never does.
export type GroupInfo = {
  name: string;
  // An encrypted picture (an attachment of the chat).
  // hash: as an attachment's (payload.ts); none in groups' older photos.
  photo?: { id: string; key: string; mime: string; hash?: string };
};

const groupInfoAad = (chatId: string, epoch: number) =>
  utf8(`ostrich/v1 group info\0${chatId}\0${epoch}`);

export function encryptGroupInfo(info: GroupInfo, groupKey: Uint8Array, epoch: number, chatId: string) {
  const nonce = randomBytes(24);
  const sealed = xchacha20poly1305(groupKey, nonce, groupInfoAad(chatId, epoch)).encrypt(
    utf8(JSON.stringify(info)),
  );

  return `${PREFIX_INFO}${epoch}:${toBase64(concat(nonce, sealed))}`;
}

export function groupInfoEpoch(encrypted: string) {
  return splitEpoch(encrypted, PREFIX_INFO)?.epoch ?? null;
}

// The group's info, or null if it cannot be read (yet).
export function decryptGroupInfo(
  encrypted: string,
  keyOf: (epoch: number) => Uint8Array | undefined,
  chatId: string,
): GroupInfo | null {
  const parts = splitEpoch(encrypted, PREFIX_INFO);
  const key = parts && keyOf(parts.epoch);

  if (!parts || !key) {
    return null;
  }

  try {
    const plain = xchacha20poly1305(key, parts.data.subarray(0, 24), groupInfoAad(chatId, parts.epoch)).decrypt(
      parts.data.subarray(24),
    );
    const info = JSON.parse(new TextDecoder().decode(plain)) as Partial<GroupInfo>;

    if (typeof info.name !== "string") {
      return null;
    }

    const photo = info.photo;

    return {
      name: info.name,
      ...(photo && typeof photo.id === "string" && typeof photo.key === "string" && typeof photo.mime === "string"
        ? {
            photo: {
              id: photo.id,
              key: photo.key,
              mime: photo.mime,
              ...(isAttachmentHash(photo.hash) ? { hash: photo.hash } : {}),
            },
          }
        : {}),
    };
  } catch {
    return null;
  }
}

// --- recovery through friends ---

// An OstrichID split among friends ("guardians") with Shamir's secret
// sharing over GF(256): any `threshold` of the shares give it back, fewer
// tell nothing about it. Each share is sealed for its guardian's public key;
// to recover, a new device asks with a one-time key pair, and the guardians
// who approve seal their share again for it. The recovery code (of the new
// device's public key) is compared aloud, so neither someone else nor the
// server can put their own key in its place. The CLI does the same
// (apps/cli/recovery_crypto.go).

const RECOVERY_INFO = "ostrich/v1 recovery";
const RECOVERY_CODE_INFO = utf8("ostrich/v1 recovery code");

// GF(256) with the AES polynomial, by logarithms (generator 3).
const GF_EXP = new Uint8Array(510);
const GF_LOG = new Uint8Array(256);

for (let i = 0, x = 1; i < 255; i++) {
  GF_EXP[i] = x;
  GF_EXP[i + 255] = x;
  GF_LOG[x] = i;
  x ^= (x << 1) ^ (x & 0x80 ? 0x11b : 0);
}

const gfMul = (a: number, b: number) => (a && b ? GF_EXP[GF_LOG[a] + GF_LOG[b]] : 0);
const gfDiv = (a: number, b: number) => (a ? GF_EXP[GF_LOG[a] + 255 - GF_LOG[b]] : 0);

// `total` shares of the secret, any `threshold` of which give it back;
// each is its x (1–total) and then one byte per byte of the secret.
// `random`: for the tests.
export function splitSecret(
  secret: Uint8Array,
  total: number,
  threshold: number,
  random: (length: number) => Uint8Array = randomBytes,
): Uint8Array[] {
  if (threshold < 2 || threshold > total || total > 255) {
    throw new Error("Choose at least 2 shares out of no more than all of them");
  }

  // Per byte: the secret, then threshold − 1 random coefficients.
  const coefficients = random(secret.length * (threshold - 1));
  const shares: Uint8Array[] = [];

  for (let x = 1; x <= total; x++) {
    const share = new Uint8Array(secret.length + 1);
    share[0] = x;

    for (let i = 0; i < secret.length; i++) {
      let y = 0;

      // Horner, from the highest coefficient down to the secret.
      for (let c = threshold - 2; c >= 0; c--) {
        y = gfMul(y ^ coefficients[i * (threshold - 1) + c], x);
      }

      share[i + 1] = y ^ secret[i];
    }

    shares.push(share);
  }

  return shares;
}

// The secret from `threshold` or more shares (Lagrange at 0).
export function combineShares(shares: Uint8Array[]): Uint8Array {
  const xs = shares.map((share) => share[0]);

  if (new Set(xs).size !== xs.length || xs.includes(0)) {
    throw new Error("The shares are not of one secret");
  }

  const secret = new Uint8Array(shares[0].length - 1);

  for (let i = 0; i < secret.length; i++) {
    let value = 0;

    shares.forEach((share, j) => {
      let weight = 1;

      xs.forEach((x, m) => {
        if (m !== j) {
          weight = gfMul(weight, gfDiv(x, x ^ xs[j]));
        }
      });

      value ^= gfMul(share[i + 1], weight);
    });

    secret[i] = value;
  }

  return secret;
}

function recoveryKey(ownPrivate: Uint8Array, otherPublic: string, context: string) {
  const shared = x25519.getSharedSecret(ownPrivate, fromBase64(otherPublic));
  return hkdf(sha256, shared, utf8(context), utf8(RECOVERY_INFO), 32);
}

// Seals data for a public key, with a one-time key of the sender's;
// `context` binds it (whose share, which request).
export function sealForRecovery(recipientPublic: string, data: Uint8Array, context: string) {
  const own = randomBytes(32);
  const nonce = randomBytes(24);
  const sealed = xchacha20poly1305(
    recoveryKey(own, recipientPublic, context),
    nonce,
    utf8(`${RECOVERY_INFO}\0${context}`),
  ).encrypt(data);

  return { sealed: toBase64(concat(nonce, sealed)), publicKey: publicKeyOf(own) };
}

// Throws if it was not sealed for this key in this context.
export function openForRecovery(ownPrivate: Uint8Array, sealerPublic: string, sealed: string, context: string) {
  const data = fromBase64(sealed);

  return xchacha20poly1305(
    recoveryKey(ownPrivate, sealerPublic, context),
    data.subarray(0, 24),
    utf8(`${RECOVERY_INFO}\0${context}`),
  ).decrypt(data.subarray(24));
}

export const shareContext = (setupId: string, guardianId: string) => `share:${setupId}:${guardianId}`;
export const requestContext = (requestId: string) => `request:${requestId}`;

// "381 904": compared aloud between the one recovering and a guardian.
export function recoveryCode(publicKey: string) {
  const hash = sha256(concat(RECOVERY_CODE_INFO, fromBase64(publicKey)));
  const n = new DataView(hash.buffer, hash.byteOffset, 4).getUint32(0) % 1_000_000;
  const digits = String(n).padStart(6, "0");

  return `${digits.slice(0, 3)} ${digits.slice(3)}`;
}

// The OstrichID as the shared secret, and back.
export const ostrichIdBytes = (normalizedId: string) => utf8(normalizedId);
export const ostrichIdFromBytes = (bytes: Uint8Array) => new TextDecoder().decode(bytes);

// The OstrichID from the shares the guardians gave, or null: tries each
// `threshold` of them (one guardian could have sent a wrong share) until
// the ID opens the account's private key.
export function recoverOstrichId(shares: Uint8Array[], threshold: number, encryptedPrivateKey: string) {
  const pick = (from: number, chosen: Uint8Array[]): string | null => {
    if (chosen.length === threshold) {
      const id = normalizeOstrichId(ostrichIdFromBytes(combineShares(chosen)));

      if (!id) {
        return null;
      }

      try {
        openPrivateKey(deriveFromOstrichId(id), encryptedPrivateKey);
        return id;
      } catch {
        return null;
      }
    }

    for (let i = from; i <= shares.length - (threshold - chosen.length); i++) {
      const found = pick(i + 1, [...chosen, shares[i]]);

      if (found) {
        return found;
      }
    }

    return null;
  };

  return shares.length >= threshold ? pick(0, []) : null;
}

function concat(a: Uint8Array, b: Uint8Array) {
  const out = new Uint8Array(a.length + b.length);
  out.set(a, 0);
  out.set(b, a.length);
  return out;
}
