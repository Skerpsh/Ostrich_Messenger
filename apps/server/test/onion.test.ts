import assert from "node:assert/strict";
import { test } from "node:test";
import type { FastifyRequest } from "fastify";
import { isOnionRequest, rateLimitKey } from "../src/onion.js";
import { hashToken } from "../src/middleware/auth.js";

const SECRET = Buffer.from("s3cret-value-for-tests");

function request(headers: Record<string, string>, ip = "127.0.0.1") {
  return { headers, ip } as unknown as FastifyRequest;
}

test("only the onion site's secret marks a request as from Tor", () => {
  assert.equal(isOnionRequest(request({ "x-ostrich-onion": SECRET.toString() }), SECRET), true);
  assert.equal(isOnionRequest(request({ "x-ostrich-onion": "guess" }), SECRET), false);
  assert.equal(isOnionRequest(request({ "x-ostrich-onion": "1" }), SECRET), false);
  assert.equal(isOnionRequest(request({}), SECRET), false);
  // No secret set: no onion service.
  assert.equal(isOnionRequest(request({ "x-ostrich-onion": "" }), null), false);
});

test("requests from the internet are counted by address", async () => {
  const key = await rateLimitKey(request({ "x-ostrich-onion": "guess" }, "203.0.113.7"), { onionSecret: SECRET });
  assert.equal(key, "203.0.113.7");
});

test("through Tor, a known session counts by itself and anything else shares one count", async () => {
  const known = hashToken("good-token");
  const check = async (tokenHash: string) => tokenHash === known;
  const onion = { "x-ostrich-onion": SECRET.toString() };
  const options = { onionSecret: SECRET, check };

  assert.equal(await rateLimitKey(request({ ...onion, authorization: "Bearer good-token" }), options), `onion:${known}`);
  assert.equal(await rateLimitKey(request({ ...onion, authorization: "Bearer made-up" }), options), "onion");
  assert.equal(await rateLimitKey(request(onion), options), "onion");
});
