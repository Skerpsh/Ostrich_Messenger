import crypto from "node:crypto";
import type { FastifyRequest } from "fastify";
import { addressKey } from "./address.js";
import { db } from "./database.js";
import { getBearerToken, hashToken } from "./middleware/auth.js";

// Requests that came through the server's Tor onion service
// (docs/tor.md, deploy/tor/). Tor hands them to the web server on this
// machine, so they all arrive from 127.0.0.1: there is no address to
// count a client by. The web server's onion site marks them with a
// header holding ONION_SECRET; the secret keeps a request from anywhere
// else from passing for one (which would hide its address from the
// logs). Without ONION_SECRET the backend knows of no onion service.
export const ONION_HEADER = "x-ostrich-onion";

const secret = process.env.ONION_SECRET ? Buffer.from(process.env.ONION_SECRET) : null;

export function isOnionRequest(request: FastifyRequest, onionSecret: Buffer<ArrayBufferLike> | null = secret): boolean {
  const value = request.headers[ONION_HEADER];

  if (!onionSecret || typeof value !== "string") {
    return false;
  }

  const given = Buffer.from(value);

  return given.length === onionSecret.length && crypto.timingSafeEqual(given, onionSecret);
}

// What the logs keep of where a request came from.
export function logAddress(request: FastifyRequest) {
  return isOnionRequest(request) ? "onion" : request.ip;
}

// What limits on unknown clients (failed logins) count a client by: its
// address, or for Tor all of the onion service's visitors together.
export function clientKey(request: FastifyRequest) {
  return isOnionRequest(request) ? "onion" : addressKey(request.ip);
}

// Whether a session token is one the server knows, remembered for a
// minute so that an onion visitor's requests do not each cost a query.
type SessionCheck = (tokenHash: string) => Promise<boolean>;

const SESSION_CACHE_MS = 60 * 1000;
const SESSION_CACHE_MAX = 10_000;

const knownSessions = new Map<string, { valid: boolean; until: number }>();

async function sessionExists(tokenHash: string) {
  const result = await db.query("SELECT 1 FROM sessions WHERE token_hash = $1 AND expires_at > NOW()", [tokenHash]);
  return result.rowCount !== 0;
}

async function validSession(tokenHash: string, check: SessionCheck) {
  const now = Date.now();
  const cached = knownSessions.get(tokenHash);

  if (cached && cached.until > now) {
    return cached.valid;
  }

  const valid = await check(tokenHash).catch(() => false);

  if (knownSessions.size >= SESSION_CACHE_MAX) {
    knownSessions.clear();
  }

  knownSessions.set(tokenHash, { valid, until: now + SESSION_CACHE_MS });
  return valid;
}

// What the rate limits count a request by. From the internet: its
// address (IPv6 by its /64). Through Tor: a logged-in session by itself,
// so that one Tor user does not use up everyone's limits; requests
// without a session the server knows (registering, logging in, a made-up
// token) share one count for all of Tor, which keeps Tor from being a
// way around the limits.
export async function rateLimitKey(
  request: FastifyRequest,
  { onionSecret = secret, check = sessionExists }: { onionSecret?: Buffer<ArrayBufferLike> | null; check?: SessionCheck } = {},
) {
  if (!isOnionRequest(request, onionSecret)) {
    return addressKey(request.ip);
  }

  const token = getBearerToken(request);

  if (token) {
    const tokenHash = hashToken(token);

    if (await validSession(tokenHash, check)) {
      return `onion:${tokenHash}`;
    }
  }

  return "onion";
}
