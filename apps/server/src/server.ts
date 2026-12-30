import Fastify, { FastifyError, FastifyInstance } from "fastify";
import websocket from "@fastify/websocket";
import rateLimit from "@fastify/rate-limit";
import cors from "@fastify/cors";

import { logAddress, rateLimitKey } from "./onion.js";
import { db, isPgError, PG_INVALID_TEXT } from "./database.js";
import { metrics } from "./metrics.js";

import authRoutes from "./routes/auth.js";
import deviceLinksRoutes from "./routes/device-links.js";
import usersRoutes from "./routes/users.js";
import chatsRoutes from "./routes/chats.js";
import messagesRoutes from "./routes/messages.js";
import serverViewRoutes from "./routes/server-view.js";
import drandRoutes from "./routes/drand.js";
import disappearRoutes from "./routes/disappear.js";
import recoveryRoutes from "./routes/recovery.js";
import { checkSwitches, CHECK_INTERVAL_MS } from "./disappear.js";
import { deliverDue, DELIVERY_INTERVAL_MS } from "./deliveries.js";
import avatarsRoutes from "./routes/avatars.js";
import pushRoutes from "./routes/push.js";
import attachmentsRoutes from "./routes/attachments.js";
import groupsRoutes from "./routes/groups.js";
import monitorRoutes from "./routes/monitor.js";
import callsRoutes from "./routes/calls.js";
import settingsRoutes from "./routes/settings.js";
import roomsRoutes from "./routes/rooms.js";
import { ensureRooms, leaveInactive } from "./rooms.js";
import { cleanupAttachments, ensureAttachmentsDir } from "./attachments.js";
import { listenForEvents } from "./realtime.js";
import { setUpSharedState, sharedRedis } from "./shared-state.js";
import websocketRoutes from "./routes/websocket.js";

const PORT = Number(process.env.PORT) || 3000;
const HOST = process.env.HOST || "0.0.0.0";

// Which proxies may set X-Forwarded-For (used for rate limiting). By default
// only a reverse proxy on the same machine, e.g. nginx on the VPS.
// Also accepts "true"/"false".
const TRUST_PROXY = parseTrustProxy(process.env.TRUST_PROXY || "loopback");

function parseTrustProxy(value: string): boolean | string {
  if (value === "true" || value === "false") {
    return value === "true";
  }

  return value;
}

// Origins allowed to call the API from a browser (Ostrich Web), comma
// separated. Any origin by default: auth uses bearer tokens, not cookies,
// so other sites cannot act on behalf of a user. The desktop app
// (apps/desktop) is always allowed: its pages come from app://ostrich,
// which no website can be.
const DESKTOP_ORIGIN = "app://ostrich";
const CORS_ORIGINS = process.env.CORS_ORIGINS?.split(",")
  .map((o) => o.trim())
  .concat(DESKTOP_ORIGIN);

const CLEANUP_INTERVAL_MS = 60 * 60 * 1000;

// Redis, to run several backend processes (on one server or more) behind
// a load balancer: they share websocket events, presence, tickets, failed
// logins and rate limits through it. Without it the backend must run as
// one process. E.g. redis://localhost:6379.
const REDIS_URL = process.env.REDIS_URL || undefined;

const server = Fastify({
  trustProxy: TRUST_PROXY,
  logger: {
    serializers: {
      // Never write credentials from URLs (?token=, ?ticket=) to the logs.
      req(request) {
        return {
          method: request.method,
          url: request.url.replace(
            /([?&](?:token|ticket)=)[^&]*/g,
            "$1[redacted]",
          ),
          // Tor's visitors (onion.ts) are written as "onion".
          remoteAddress: logAddress(request),
        };
      },
    },
  },
});

// Health checks and the monitoring's own requests are not counted.
server.addHook("onResponse", async (request, reply) => {
  if (/^\/api\/(health|internal\/)/.test(request.url)) {
    return;
  }

  metrics.requests++;

  if (reply.statusCode >= 500) {
    metrics.serverErrors++;
  } else if (reply.statusCode === 429) {
    metrics.rateLimited++;
  }
});

server.setErrorHandler((error: FastifyError, request, reply) => {
  if (error.validation) {
    return reply.status(400).send({
      error: error.message,
    });
  }

  if (isPgError(error, PG_INVALID_TEXT)) {
    return reply.status(400).send({
      error: "Invalid identifier",
    });
  }

  if (error.statusCode && error.statusCode < 500) {
    return reply.status(error.statusCode).send({
      error: error.message,
    });
  }

  request.log.error(error);

  return reply.status(500).send({
    error: "Internal server error",
  });
});

// Registered after the rate limit plugin, so its limit applies.
async function healthRoutes(instance: FastifyInstance) {
  instance.get(
    "/api/health",
    {
      config: {
        rateLimit: {
          max: 30,
          timeWindow: "1 minute",
        },
      },
    },
    async () => {
      await db.query("SELECT 1");
      await sharedRedis()?.ping();

      return {
        status: "ok",
        database: "connected",
        ...(sharedRedis() ? { redis: "connected" } : {}),
      };
    },
  );
}

// Expired sessions and username reservations; attachments never sent or
// whose message is gone; users long away taken out of rooms.
async function deleteExpired() {
  try {
    await db.query("DELETE FROM sessions WHERE expires_at <= NOW()");
    await db.query("DELETE FROM username_reservations WHERE reserved_until <= NOW()");
    await cleanupAttachments();
    await leaveInactive();
  } catch (error) {
    server.log.error(error, "failed to delete expired rows");
  }
}

// Sealed letters whose time has come (deliveries.ts); one round at a time.
let delivering = false;

async function deliverSurprises() {
  if (delivering) {
    return;
  }

  delivering = true;

  try {
    await deliverDue();
  } catch (error) {
    server.log.error(error, "failed to deliver surprises");
  } finally {
    delivering = false;
  }
}

// "If I disappear": warnings and switches that go off (disappear.ts).
let checkingDisappear = false;

async function checkDisappear() {
  if (checkingDisappear) {
    return;
  }

  checkingDisappear = true;

  try {
    await checkSwitches();
  } catch (error) {
    server.log.error(error, "failed to check \"If I disappear\"");
  } finally {
    checkingDisappear = false;
  }
}

const start = async () => {
  try {
    if (!CORS_ORIGINS && process.env.NODE_ENV === "production") {
      server.log.warn(
        "CORS_ORIGINS is not set: the API accepts browser requests from any origin",
      );
    }

    await server.register(cors, {
      origin: CORS_ORIGINS ?? true,
      // PUT/PATCH/DELETE: avatars, edits, deletions, settings.
      methods: ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE"],
    });

    await setUpSharedState(REDIS_URL, (error) => server.log.error(error, "redis error"));
    listenForEvents();

    if (REDIS_URL) {
      server.log.info("sharing state through Redis: several processes can run");
    }

    await server.register(rateLimit, {
      // For routes without a `rateLimit` config of their own, together.
      max: 600,
      timeWindow: "1 minute",
      // By address; through Tor by session (onion.ts).
      keyGenerator: (request) => rateLimitKey(request),
      // Counted for all processes together.
      // Redis down: requests go through rather than fail.
      ...(sharedRedis() ? { redis: sharedRedis()!, nameSpace: "ostrich:rate-limit:", skipOnError: true } : {}),
    });

    await server.register(websocket, {
      options: {
        maxPayload: 64 * 1024,
      },
    });

    await server.register(healthRoutes);
    await server.register(websocketRoutes);
    await server.register(authRoutes);
    await server.register(deviceLinksRoutes);
    await server.register(usersRoutes);
    await server.register(chatsRoutes);
    await server.register(messagesRoutes);
    await server.register(serverViewRoutes);
    await server.register(drandRoutes);
    await server.register(disappearRoutes);
    await server.register(recoveryRoutes);
    await server.register(avatarsRoutes);
    await server.register(pushRoutes);
    await server.register(attachmentsRoutes);
    await server.register(groupsRoutes);
    await server.register(monitorRoutes);
    await server.register(callsRoutes);
    await server.register(settingsRoutes);
    await server.register(roomsRoutes);

    await ensureAttachmentsDir();
    await ensureRooms();

    await server.listen({
      port: PORT,
      host: HOST,
    });

    deleteExpired();
    setInterval(deleteExpired, CLEANUP_INTERVAL_MS).unref();
    setInterval(deliverSurprises, DELIVERY_INTERVAL_MS).unref();
    setInterval(checkDisappear, CHECK_INTERVAL_MS).unref();
  } catch (error) {
    server.log.error(error);
    process.exit(1);
  }
};

const shutdown = async () => {
  try {
    await server.close();
    await db.end();
  } finally {
    process.exit(0);
  }
};

process.on("SIGINT", shutdown);
process.on("SIGTERM", shutdown);

start();
