-- Keys the server makes for itself on first use, shared by all its processes
-- (src/blob-links.ts: the Ed25519 seed that signs download links).
CREATE TABLE server_keys (
  name       TEXT PRIMARY KEY,
  value      BYTEA NOT NULL,
  created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
