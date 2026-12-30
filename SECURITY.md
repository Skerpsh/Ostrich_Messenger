# Security policy

Ostrich is an end-to-end encrypted messenger, so security reports matter to
us more than any other kind.

## Reporting a vulnerability

**Do not open a public issue.** Report it privately through GitHub:
**Security** tab → **Report a vulnerability**
([direct link](https://github.com/Skerpsh/Ostrich_Messenger/security/advisories/new)),
or by email to **[security@ostrich-messenger.com](mailto:security@ostrich-messenger.com)**.

Please include:

- what an attacker can do (read messages, impersonate a user, take over an
  account, crash the server, ...) and what they need for it (a malicious
  server, a member of the chat, network access, ...);
- steps to reproduce or a proof of concept;
- the affected part: backend, web/mobile app, CLI or the encryption scheme.

You should get an answer within a few days. Once a fix is released, we are
happy to credit you in the release notes if you want.

## Scope

Especially interesting:

- anything that lets the **server** or a network attacker read, change,
  reorder, replay or forge messages, files or group data, or listen in on a
  call without the Ostrich handshake noticing
  ([`apps/mobile-web/src/features/calls/handshake.ts`](apps/mobile-web/src/features/calls/handshake.ts));
- weaknesses in the encryption scheme
  ([`apps/mobile-web/src/crypto/crypto.ts`](apps/mobile-web/src/crypto/crypto.ts),
  [`apps/cli/crypto.go`](apps/cli/crypto.go)) or differences between the two
  implementations;
- ways to get the OstrichID or a private key off a device;
- authentication, session and access-control bugs in the API.

Known limitations, by design:

- The server sees metadata: who talks to whom, when (calls included),
  message sizes, IP addresses and profile photos. A call that goes straight
  between the devices shows each one the other's IP address. Through Tor
  ([`docs/tor.md`](docs/tor.md)) the server does not see the IP address,
  and calls ask first, as they cannot go through Tor; the rest of this
  metadata stays.
- Inside a group, members share the group key, so a member working with the
  server could make a message look like another member's.
- Who is in a group is a chain of changes signed by whoever made them (an
  admin adding or removing someone, the owner changing roles;
  [`apps/mobile-web/src/crypto/group-chain.ts`](apps/mobile-web/src/crypto/group-chain.ts)),
  and the apps give a group's keys only to members it proves. What is left:
  the server can hold back the latest changes from some members (it cannot
  forge them); it may mark anyone as gone (leaving and deleted accounts are
  not signed), which only takes access away; a group made before signed
  members takes the server's list once, when an admin's updated app first
  signs it; and a member's signing key is trusted on first sight, like the
  public key, unless safety codes are compared. Rooms (anonymous, anyone can
  join) are not signed.
- Without comparing safety codes, the first key a client sees for a contact
  is trusted.
- In a browser, the account's private key and session are kept unencrypted
  in the browser's data, and the app lock only locks the screens: anyone who
  can copy the browser profile has them. The phones keep them in the
  Keychain / Keystore, and the desktop app encrypts them with the system's
  keyring, except on Linux without one (it says so under App lock).

## Status

Ostrich has **not** had an independent security audit. Use it with that in
mind.
