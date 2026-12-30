import * as SecureStore from "expo-secure-store";

// Tor mode on the phones (api/config.ts): the app talks only to the
// server's onion address, which a phone reaches through Orbot (its VPN
// mode, with Ostrich among the apps it routes). Read before anything
// connects, so it is kept where it can be read at once.
//
// Kept when the device is wiped (features/lock/wipe.ts): it is how this
// device connects, not data, and a wipe must not send the next
// connection around Tor.
const KEY = "ostrich-tor-mode";

// Never set on the phones: the web app opened at an onion address.
export const ONION_SITE = false;

export function savedTorMode(): boolean {
  try {
    return SecureStore.getItem(KEY) === "on";
  } catch {
    return false;
  }
}

// Saved; the app then starts again to connect the new way.
export async function saveTorMode(on: boolean): Promise<void> {
  if (on) {
    await SecureStore.setItemAsync(KEY, "on");
  } else {
    await SecureStore.deleteItemAsync(KEY);
  }
}
