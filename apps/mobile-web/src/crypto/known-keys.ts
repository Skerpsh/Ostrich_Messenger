import { getItem, setItem } from "@/platform/storage";

// The keys each contact had when this device first saw them: their public
// key, and their signing key once their app has one (crypto.ts
// signingKeyOf). A different key later means the contact set up a new
// account key, or the server is swapping keys to read the chat or to sign
// group changes as them: the chat then asks the user to compare the safety
// code. One entry per contact (secure storage on the phones limits the size
// of a value): "public" or "public signing".

function storageKey(ownId: string, peerId: string) {
  return `ostrich-peer-key-${ownId}-${peerId}`;
}

export type PeerKeyState = "first" | "known" | "changed";

const entry = (publicKey: string, signingKey?: string | null) => (signingKey ? `${publicKey} ${signingKey}` : publicKey);

// Remembers the keys the first time (a signing key also when it comes
// later); "changed" if one differs from the one remembered.
export async function checkPeerKey(
  ownId: string,
  peerId: string,
  publicKey: string,
  signingKey?: string | null,
): Promise<PeerKeyState> {
  const known = await getItem(storageKey(ownId, peerId));

  if (known === null) {
    await setItem(storageKey(ownId, peerId), entry(publicKey, signingKey));
    return "first";
  }

  const [knownPublic, knownSigning] = known.split(" ");

  if (knownPublic !== publicKey || (signingKey && knownSigning && knownSigning !== signingKey)) {
    return "changed";
  }

  if (signingKey && !knownSigning) {
    await setItem(storageKey(ownId, peerId), entry(publicKey, signingKey));
  }

  return "known";
}

// The user has checked the safety code of the new keys.
export async function acceptPeerKey(ownId: string, peerId: string, publicKey: string, signingKey?: string | null) {
  await setItem(storageKey(ownId, peerId), entry(publicKey, signingKey));
}
