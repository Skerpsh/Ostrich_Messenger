// Tor mode on the web (api/config.ts):
// - the web app opened at the server's onion address, in Tor Browser: all
//   of it goes through Tor already, and the API is at the same address;
// - the desktop app with "Connect through Tor" on: its window goes through
//   a Tor proxy on this computer (apps/desktop/main.js), which it says in
//   window.ostrichDesktop.tor.
type DesktopTor = {
  tor?: { enabled: boolean };
  setTorMode?: (on: boolean) => Promise<unknown>;
};

const desktop = (globalThis as { ostrichDesktop?: DesktopTor }).ostrichDesktop;

export const ONION_SITE = typeof location !== "undefined" && /\.onion$/i.test(location.hostname);

export function savedTorMode(): boolean {
  return ONION_SITE || desktop?.tor?.enabled === true;
}

// The desktop app saves it and starts again; a browser has nothing to save.
export async function saveTorMode(on: boolean): Promise<void> {
  if (!desktop?.setTorMode) {
    throw new Error("Tor mode is set in the desktop app and the phone apps");
  }

  await desktop.setTorMode(on);
}
