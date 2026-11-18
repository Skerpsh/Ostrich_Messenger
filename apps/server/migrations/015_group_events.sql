-- Signed group members (src/group-events.ts; the apps check them,
-- apps/mobile-web/src/crypto/group-chain.ts): every change to who is in a
-- group is an event signed by whoever made it, tied to the one before by its
-- hash, so the apps wrap the group's keys only for members the chain proves.

-- The account's Ed25519 public key (made from its private key on the device).
ALTER TABLE users ADD COLUMN signing_key TEXT;

CREATE TABLE group_events (
  chat_id    UUID NOT NULL REFERENCES chats(id) ON DELETE CASCADE,
  seq        INTEGER NOT NULL,
  -- The signed text and its signature ("" for the server's "gone").
  body       TEXT NOT NULL,
  sig        TEXT NOT NULL,
  created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
  PRIMARY KEY (chat_id, seq)
);
