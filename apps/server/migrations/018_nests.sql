-- Ostrich Nest, stage 1 (src/nests.ts): volunteer nodes that keep copies of
-- encrypted files and serve them to the apps. The originals always stay
-- here; a nest only takes download traffic. Unused unless NESTS=on.

-- A nest, known by its own Ed25519 key: it signs every request it makes,
-- so this table holds nothing that lets anyone act as a nest.
CREATE TABLE nests (
  id             UUID PRIMARY KEY,
  public_key     BYTEA NOT NULL UNIQUE,
  -- Where the apps reach it: an origin, https://host[:port].
  url            TEXT NOT NULL,
  version        TEXT NOT NULL DEFAULT '',
  -- checking: registered, not reached yet; active: reached, gets work and
  -- is offered to the apps; unreachable: the last check failed; paused: it
  -- said it is stopping.
  state          TEXT NOT NULL DEFAULT 'checking'
                 CHECK (state IN ('checking', 'active', 'unreachable', 'paused')),
  capacity_bytes BIGINT NOT NULL DEFAULT 0,
  used_bytes     BIGINT NOT NULL DEFAULT 0,
  -- What it says it served, in total: the share of download traffic that
  -- nests carry.
  served_bytes   BIGINT NOT NULL DEFAULT 0,
  served_count   BIGINT NOT NULL DEFAULT 0,
  -- Downloads from it that apps reported as failed.
  failures       BIGINT NOT NULL DEFAULT 0,
  checked_at     TIMESTAMPTZ,
  last_seen_at   TIMESTAMPTZ NOT NULL DEFAULT NOW(),
  created_at     TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- Which nest was given which file (by the SHA-256 of its ciphertext, so
-- copies of one file are kept once), and whether it said it stores it.
CREATE TABLE nest_blobs (
  nest_id     UUID NOT NULL REFERENCES nests(id) ON DELETE CASCADE,
  sha256      BYTEA NOT NULL,
  stored      BOOLEAN NOT NULL DEFAULT FALSE,
  assigned_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
  PRIMARY KEY (nest_id, sha256)
);

CREATE INDEX nest_blobs_sha256_idx ON nest_blobs (sha256);

-- Files by content: which nests may keep a file, and which nest copies
-- are of files gone from here.
CREATE INDEX attachments_sha256_idx ON attachments (sha256) WHERE sha256 IS NOT NULL;

-- Recent files with a hash: what nests are given first.
CREATE INDEX attachments_hashed_created_at_idx ON attachments (created_at) WHERE sha256 IS NOT NULL;
