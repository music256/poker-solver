// SPDX-License-Identifier: AGPL-3.0-or-later
import { OAuthLedger, authorized, oauth } from "./oauth.js";
export { OAuthLedger };

export const BACKEND_KEY = "bakdaeng:backend:v1";
export const OFFLINE = "Bak-Daeng (Kaggle Heavy Solver 30GB) is currently offline. Please start the Kaggle Runner notebook.";
const headers = { "Cache-Control": "no-store", "X-Content-Type-Options": "nosniff" };
const protocol = new Set(["2025-03-26", "2025-06-18", "2025-11-25"]);
const encoder = new TextEncoder();

function json(value, status = 200, extra = {}) {
  return Response.json(value, { status, headers: { ...headers, ...extra } });
}

function method(allow) {
  return new Response(null, { status: 405, headers: { ...headers, Allow: allow } });
}

function canonicalOrigin(value) {
  try {
    const url = new URL(value);
    if (url.protocol === "https:" && url.hostname.endsWith(".workers.dev") && url.origin === value) return value;
  } catch { /* fail closed */ }
  return null;
}

// A single assigned HTTPS Quick Tunnel host. No alternate ports, credentials,
// paths, query, fragments, IDNs, IP addresses, or redirect following.
export function backendOrigin(value) {
  if (typeof value !== "string" || !/^https:\/\/[a-z0-9]+(?:-[a-z0-9]+)*\.trycloudflare\.com\/?$/.test(value)) return null;
  try {
    const url = new URL(value);
    return url.hostname.split(".")[0].length <= 63 ? url.origin : null;
  } catch { return null; }
}

async function sameSecret(a, b) {
  if (!a || typeof b !== "string" || b.length < 32 || a.length > 512) return false;
  const [left, right] = await Promise.all([a, b].map(async (x) =>
    new Uint8Array(await crypto.subtle.digest("SHA-256", encoder.encode(x)))));
  if (crypto.subtle.timingSafeEqual) return crypto.subtle.timingSafeEqual(left, right);
  return left.reduce((diff, n, i) => diff | (n ^ right[i]), 0) === 0;
}

class BadBody extends Error {
  constructor(status) { super("Invalid request body"); this.status = status; }
}

async function boundedJSON(request, limit) {
  if (request.headers.get("content-type")?.split(";")[0].trim().toLowerCase() !== "application/json" ||
      ![null, "identity"].includes(request.headers.get("content-encoding"))) throw new BadBody(415);
  const length = request.headers.get("content-length");
  if (length !== null && (!/^\d+$/.test(length) || +length > limit)) throw new BadBody(413);
  if (!request.body) throw new BadBody(400);
  const reader = request.body.getReader();
  const chunks = [];
  let size = 0;
  try {
    while (true) {
      const { value, done } = await reader.read();
      if (done) break;
      size += value.byteLength;
      if (size > limit) {
        // Stop reading without waiting for the rest of an oversized upload.
        void reader.cancel().catch(() => {});
        throw new BadBody(413);
      }
      chunks.push(value);
    }
  } finally { reader.releaseLock(); }
  const raw = new Uint8Array(size);
  let offset = 0;
  for (const chunk of chunks) { raw.set(chunk, offset); offset += chunk.length; }
  try {
    return { raw, parsed: JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(raw)) };
  } catch { throw new BadBody(400); }
}

function bear(request) {
  return /^Bearer (\S+)$/i.exec(request.headers.get("authorization") ?? "")?.[1];
}

async function register(request, env) {
  if (request.method !== "POST") return method("POST");
  if (!await sameSecret(bear(request), env.INTERNAL_BRIDGE_SECRET)) return json({ error: "Unauthorized" }, 401);
  const { parsed } = await boundedJSON(request, 4096);
  const backend = backendOrigin(parsed?.backend_url);
  if (!backend || !parsed || Array.isArray(parsed) || Object.keys(parsed).length !== 1) {
    return json({ error: "Expected backend_url: https://<name>.trycloudflare.com" }, 400);
  }
  const now = new Date().toISOString();
  await env.SOLVER_KV.put(BACKEND_KEY, JSON.stringify({ backend_url: backend, registered_at: now }));
  return json({ ok: true, registered_at: now });
}

function unavailable(message) {
  if (!Object.hasOwn(message, "id")) return new Response(null, { status: 503, headers });
  if (message.method === "tools/call") {
    return json({ jsonrpc: "2.0", id: message.id, result: { isError: true, content: [{ type: "text", text: OFFLINE }] } });
  }
  return json({ jsonrpc: "2.0", id: message.id, error: { code: -32000, message: OFFLINE } });
}

async function mcp(request, env, origin, proxyFetch) {
  // This is a server-to-server endpoint; do not service browser-origin requests.
  if (request.headers.has("origin")) return json({ error: "Forbidden" }, 403);
  if (!await authorized(request, env, origin)) {
    return json({ error: "Unauthorized" }, 401, {
      "WWW-Authenticate": `Bearer resource_metadata="${origin}/.well-known/oauth-protected-resource/mcp"`,
    });
  }
  if (request.method !== "POST") return method("POST"); // No SSE stream or MCP sessions to delete.
  const version = request.headers.get("mcp-protocol-version");
  if (version !== null && !protocol.has(version)) return json({ error: "Unsupported MCP version" }, 400);
  const { raw, parsed } = await boundedJSON(request, 1024 * 1024);
  if (!parsed || Array.isArray(parsed) || parsed.jsonrpc !== "2.0" || typeof parsed.method !== "string" ||
      (Object.hasOwn(parsed, "id") && !["number", "string"].includes(typeof parsed.id))) {
    return json({ jsonrpc: "2.0", id: null, error: { code: -32600, message: "Invalid Request" } }, 400);
  }
  const saved = await env.SOLVER_KV.get(BACKEND_KEY, "json");
  const backend = backendOrigin(saved?.backend_url);
  if (!backend || typeof env.INTERNAL_BRIDGE_SECRET !== "string" || env.INTERNAL_BRIDGE_SECRET.length < 32) {
    return unavailable(parsed);
  }
  const upstreamHeaders = {
    Accept: "application/json, text/event-stream",
    "Content-Type": "application/json",
    "X-Bridge-Secret": env.INTERNAL_BRIDGE_SECRET,
  };
  if (version) upstreamHeaders["MCP-Protocol-Version"] = version;
  let upstream;
  try {
    upstream = await proxyFetch(backend + "/mcp", {
      method: "POST", headers: upstreamHeaders, body: raw, redirect: "manual",
      signal: AbortSignal.timeout(35_000),
    });
  } catch { return unavailable(parsed); }
  if (upstream.status >= 500 || (upstream.status >= 300 && upstream.status < 400) || upstream.status === 403) {
    if (upstream.body) void upstream.body.cancel().catch(() => {});
    return unavailable(parsed);
  }
  if (upstream.status === 202 && !Object.hasOwn(parsed, "id")) {
    if (upstream.body) void upstream.body.cancel().catch(() => {});
    return new Response(null, { status: 202, headers });
  }
  const contentType = upstream.headers.get("content-type")?.split(";")[0].trim();
  if (contentType !== "application/json") {
    if (upstream.body) void upstream.body.cancel().catch(() => {});
    return unavailable(parsed);
  }
  return new Response(upstream.body, {
    status: upstream.status,
    headers: { ...headers, "Content-Type": "application/json" },
  });
}

export function createHandler(proxyFetch = (...args) => fetch(...args)) {
  return {
    async fetch(request, env) {
      const url = new URL(request.url);
      const origin = canonicalOrigin(env.PUBLIC_ORIGIN);
      if (!origin || origin !== url.origin) return json({ error: "Not Found" }, 404);
      try {
        if (url.pathname === "/internal/register") return await register(request, env);
        if (url.pathname === "/mcp") return await mcp(request, env, origin, proxyFetch);
        return await oauth(request, env, origin) ?? json({ error: "Not Found" }, 404);
      } catch (error) {
        if (error instanceof BadBody) return json({ error: error.message }, error.status);
        // Do not leak infrastructure URLs, OAuth state, or credentials.
        return json({ error: "Service unavailable" }, 503);
      }
    },
  };
}

export default createHandler();
