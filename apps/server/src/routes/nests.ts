import crypto from "node:crypto";
import { FastifyInstance, FastifyReply, FastifyRequest } from "fastify";
import { authenticate } from "../middleware/auth.js";
import {
  findNest,
  heartbeat,
  Heartbeat,
  leaveNest,
  Nest,
  nestOrigin,
  nestSettings,
  parseNestAuth,
  PROTOCOL,
  registerNest,
  reportFailure,
  SHA256_HEX,
  verifyRequest,
} from "../nests.js";

// Ostrich Nest (src/nests.ts): what nests call, and where apps report a
// nest that failed them. None of it exists unless NESTS=on.

declare module "fastify" {
  interface FastifyRequest {
    rawBody?: Buffer;
  }
}

const hashList = { type: "array", maxItems: 200_000, items: { type: "string", pattern: "^[0-9a-f]{64}$" } } as const;
const bytes = { type: "integer", minimum: 0, maximum: Number.MAX_SAFE_INTEGER } as const;

const NOT_A_NEST = "This request is not signed by a registered nest";

function sameSecret(given: string, expected: string) {
  const hash = (value: string) => crypto.createHash("sha256").update(value).digest();
  return crypto.timingSafeEqual(hash(given), hash(expected));
}

// The nest that signed this request, or null (answered 401 then).
async function signedBy(request: FastifyRequest, reply: FastifyReply): Promise<Nest | null> {
  const auth = parseNestAuth(request.headers.authorization);
  const nest = auth && auth.id !== "new" ? await findNest(auth.id) : null;

  if (!auth || !nest || !verifyRequest(nest.public_key, auth, request.method, request.url, request.rawBody ?? Buffer.alloc(0))) {
    reply.status(401).send({ error: NOT_A_NEST });
    return null;
  }

  return nest;
}

export default async function nestsRoutes(server: FastifyInstance) {
  if (!nestSettings().enabled) {
    return;
  }

  // Requests are signed over their exact bytes, so the body is kept as it
  // came. A nest's first heartbeat lists everything it holds.
  server.removeContentTypeParser("application/json");
  server.addContentTypeParser(
    "application/json",
    { parseAs: "buffer", bodyLimit: 16 * 1024 * 1024 },
    (request, body, done) => {
      request.rawBody = body as Buffer;

      try {
        done(null, body.length === 0 ? {} : JSON.parse(body.toString("utf8")));
      } catch {
        done(Object.assign(new Error("The body is not valid JSON"), { statusCode: 400 }), undefined);
      }
    },
  );

  // Whether this server takes nests, for the apps (to show the setting
  // "Use only the main server") and for nests.
  server.get("/api/nests/info", async () => ({ enabled: true, protocol: PROTOCOL }));

  server.post<{ Body: { public_key: string; url: string; capacity_bytes: number; version?: string } }>(
    "/api/nests/register",
    {
      config: { rateLimit: { max: 10, timeWindow: "1 hour" } },
      schema: {
        body: {
          type: "object",
          required: ["public_key", "url", "capacity_bytes"],
          properties: {
            public_key: { type: "string", maxLength: 64 },
            url: { type: "string", maxLength: 300 },
            capacity_bytes: bytes,
            version: { type: "string", maxLength: 40 },
          },
        },
      },
    },
    async (request, reply) => {
      const { joinToken, allowPrivate } = nestSettings();
      const join = request.headers["x-nest-join"];

      if (joinToken && (typeof join !== "string" || !sameSecret(join, joinToken))) {
        return reply.status(403).send({ error: "This server takes only nests it invited: X-Nest-Join is missing or wrong" });
      }

      const publicKey = Buffer.from(request.body.public_key, "base64");
      const auth = parseNestAuth(request.headers.authorization);

      // Signed with the key it registers: it has the key.
      if (
        publicKey.length !== 32 ||
        auth?.id !== "new" ||
        !verifyRequest(publicKey, auth, request.method, request.url, request.rawBody ?? Buffer.alloc(0))
      ) {
        return reply.status(401).send({ error: "Sign the request with the key you register" });
      }

      const origin = nestOrigin(request.body.url, allowPrivate);

      if ("error" in origin) {
        return reply.status(400).send({ error: origin.error });
      }

      const id = await registerNest(publicKey, origin.origin, request.body.capacity_bytes, request.body.version ?? "");

      return reply.status(201).send({ nest_id: id, protocol: PROTOCOL });
    },
  );

  server.post<{ Body: Heartbeat }>(
    "/api/nests/heartbeat",
    {
      config: { rateLimit: { max: 30, timeWindow: "1 minute" } },
      schema: {
        body: {
          type: "object",
          required: ["capacity_bytes", "used_bytes", "served_bytes", "served_count"],
          properties: {
            capacity_bytes: bytes,
            used_bytes: bytes,
            served_bytes: bytes,
            served_count: bytes,
            inventory: hashList,
            stored: hashList,
            failed: hashList,
            dropped: hashList,
            stopping: { type: "boolean" },
          },
        },
      },
    },
    async (request, reply) => {
      const nest = await signedBy(request, reply);

      if (!nest) {
        return reply;
      }

      return reply.header("Cache-Control", "no-store").send(await heartbeat(nest, request.body));
    },
  );

  // It leaves for good: its copies are forgotten.
  server.post("/api/nests/leave", { config: { rateLimit: { max: 10, timeWindow: "1 minute" } } }, async (request, reply) => {
    const nest = await signedBy(request, reply);

    if (!nest) {
      return reply;
    }

    await leaveNest(nest.id);
    return reply.status(204).send();
  });

  // An app could not download a file from a nest (timeout, error, or a
  // file that was not the one it asked for).
  server.post<{ Params: { id: string }; Body: { sha256: string; reason: string } }>(
    "/api/nests/:id/report",
    {
      preHandler: authenticate,
      config: { rateLimit: { max: 60, timeWindow: "1 minute" } },
      schema: {
        params: { type: "object", required: ["id"], properties: { id: { type: "string", format: "uuid" } } },
        body: {
          type: "object",
          required: ["sha256", "reason"],
          properties: {
            sha256: { type: "string", pattern: SHA256_HEX.source },
            reason: { type: "string", enum: ["timeout", "error", "hash"] },
          },
        },
      },
    },
    async (request, reply) => {
      await reportFailure(request.params.id);
      return reply.status(204).send();
    },
  );
}
