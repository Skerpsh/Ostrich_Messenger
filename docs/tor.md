# Ostrich over Tor

Ostrich's messages are end-to-end encrypted, so the server cannot read
them. But without Tor the server, and anyone watching your network, sees
your IP address: roughly where you are and which network you use. Through
[Tor](https://www.torproject.org) the server sees a connection from Tor
and nothing about where it came from.

The server has an **onion address** (a `.onion` site, reachable only
through Tor) that serves the web app and the API:

```
http://gerdzt7dsnb52f7rbskkmrhioersm4mqexwuk6xkfkkff7qxafdhohqd.onion
```
 Traffic to it never
leaves the Tor network, so no Tor exit relay sees it either. The web app
in Tor Browser, the phones and (if you set it) the CLI use it; the
desktop app reaches the usual address through Tor, over HTTPS, so the Tor
exit relay sees only that it connects to Ostrich's server.

## How to connect

| App | How | What you need |
|---|---|---|
| Web | Open the onion address in [Tor Browser](https://www.torproject.org/download/) (Tor Browser also offers it on its own when you open the usual site). Security level **Standard**: the app needs JavaScript. | Tor Browser |
| Desktop (Windows, Linux) | **Settings → Privacy & security → Connect through Tor**. Ostrich restarts and sends everything, its updates included, through Tor on your computer (port 9050, else Tor Browser's 9150 while it is open). If neither is running, Ostrich stays offline instead of connecting without Tor. | The Tor service, or Tor Browser open |
| Android | Install [Orbot](https://orbot.app), turn on its VPN mode and choose Ostrich among the apps it routes. Then **Settings → Privacy & security → Connect through Tor**. The app then talks only to the onion address, which nothing but Tor reaches: if Orbot is off, Ostrich is offline rather than connecting without it. | Orbot |
| iOS | As on Android, with Orbot for iOS. | Orbot |
| Terminal (CLI) | `OSTRICH_TOR=1 ostrich` (Tor on port 9050), or `OSTRICH_TOR=127.0.0.1:9150` for Tor Browser's. Add `OSTRICH_SERVER=http://<onion address>` to stay inside Tor all the way; the CLI asks you to log in once for that address. | The Tor service or Tor Browser |

The phone apps know the address from `DEFAULT_ONION_URL` in
`apps/mobile-web/src/api/config.ts`; the switch is there from the first
release that has it.

## What changes in Tor mode

- **Calls ask first.** Calls cannot go through Tor: their audio and video
  travel over UDP, which Tor does not carry. Starting or answering a call
  in Tor mode shows a warning that the other person, or the call server
  when it relays the call, will see your IP address; nothing of the call
  is set up unless you agree. Tor Browser has calls turned off entirely.
  On a phone, Orbot may not let a call connect at all.
- **No link previews are made.** A phone makes them by loading the linked
  site itself; in Tor mode it does not. Previews others send still show.
- **Everything is slower.** Each request crosses several Tor relays.
  Messages take a moment longer; files load noticeably slower.

## What Tor hides, and what it does not

Tor hides **where you are**. It does not make you anonymous to Ostrich:

- **The server still knows your account**: your username, profile, which
  chats and groups you are in, whom you write to and when, how much, and
  when you are online. Tor only removes your IP address from that.
- **Push notifications** come through Google (Android) or Apple (iOS)
  outside Tor; they carry no message text, but those companies see that
  your phone gets an Ostrich notification and when. Turn notifications off
  in the phone's settings if that matters to you.
- **Links you open** in a chat open in your normal browser, outside Tor,
  unless that browser is Tor Browser.
- **Your account is not hidden by Tor.** If you ever used it without Tor,
  the server may have seen your address then. For an identity that was
  never linked to your address, create the account through Tor and use
  it only through Tor.
- **Someone who watches both your connection and the server's** can match
  them by timing. Tor does not protect against an observer that large.
- **Mistakes outside the app**, such as telling someone your name or
  sharing a photo with its location, are not something Tor can fix.

## For the server

The onion service, its web server site and the backend's settings are in
[`deploy/README.md`](../deploy/README.md#tor-onion-service) and
[`deploy/tor/`](../deploy/tor). In short:

- Tor runs a **single onion service**: one hop on the server's side, as
  the server's location is public anyway (it hosts the website); visitors
  keep all three of their own hops. It is faster that way.
- Every visitor through Tor arrives from `127.0.0.1`, so the backend
  cannot count them by address. The onion site marks their requests with
  a secret header (`ONION_SECRET`); the backend then counts a logged-in
  session by itself, and everything else from Tor (registering, logging
  in) together, as if from one address. One busy Tor user therefore does
  not use up the limits of the others, and Tor is not a way around them.
  Wrong passwords over Tor count for all of Tor together: they can keep
  an account's logins over Tor out for 15 minutes, never its logins from
  the internet.
- The backend's log writes Tor's visitors as `onion`, never an address.
- Against floods, Tor asks visitors for a small proof of work under load
  (Tor 0.4.8 or newer) and limits introductions.
