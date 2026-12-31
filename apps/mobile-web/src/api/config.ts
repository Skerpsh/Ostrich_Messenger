import { Platform } from "react-native";
import { ONION_SITE, savedTorMode } from "@/platform/tor";

// Backend address. Override with EXPO_PUBLIC_API_URL, e.g. in .env.local:
// EXPO_PUBLIC_API_URL=http://192.168.1.10:3000
// (scripts/add-csp.mjs reads the default from the line below.)
const PUBLIC_API_URL = (
  process.env.EXPO_PUBLIC_API_URL || "https://api.ostrich-messenger.online"
).replace(/\/+$/, "");

// The server's Tor onion service (docs/tor.md), e.g.
// http://<56 characters>.onion; empty while it has none. Override with
// EXPO_PUBLIC_ONION_URL. Builds for another server have none unless given.
const DEFAULT_ONION_URL = "http://gerdzt7dsnb52f7rbskkmrhioersm4mqexwuk6xkfkkff7qxafdhohqd.onion";

export const ONION_URL = (
  process.env.EXPO_PUBLIC_ONION_URL || (process.env.EXPO_PUBLIC_API_URL ? "" : DEFAULT_ONION_URL)
).replace(/\/+$/, "");

// Tor mode can be turned on here: in the desktop app (through a Tor proxy
// on the computer), and in the phone apps once the server has an onion
// address (reached through Orbot; plugins/onion-cleartext.js lets them
// use plain http:// there). In a browser it is on by itself at the
// onion address, in Tor Browser.
export const TOR_SWITCHABLE =
  !ONION_SITE &&
  (Platform.OS === "web"
    ? Boolean((globalThis as { ostrichDesktop?: { setTorMode?: unknown } }).ostrichDesktop?.setTorMode)
    : Boolean(ONION_URL));

// Everything this app does goes through Tor: the server does not see this
// device's IP address. What still could reveal it (calls, link previews)
// asks first or is off; see docs/tor.md.
export const TOR_MODE = Platform.OS === "web" ? savedTorMode() : Boolean(ONION_URL) && savedTorMode();

// Where the app talks to the server:
// - the web app at the onion address: that address (the onion site
//   passes /api and /ws on to the backend, deploy/tor/);
// - the phones in Tor mode: the onion address, which only Tor reaches,
//   so nothing goes around it;
// - the desktop app in Tor mode: the usual address, over HTTPS through the
//   Tor proxy (its pages are a secure origin, from which Chromium does
//   not load plain http:// onion addresses).
export const API_URL = ONION_SITE
  ? location.origin
  : TOR_MODE && Platform.OS !== "web"
    ? ONION_URL
    : PUBLIC_API_URL;

// https -> wss, http -> ws
export const WS_URL = API_URL.replace(/^http/, "ws") + "/ws";
