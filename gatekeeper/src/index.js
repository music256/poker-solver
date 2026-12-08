// SPDX-License-Identifier: AGPL-3.0-or-later
import { OAuthLedger, authorized, oauth } from "./oauth.js";
export { OAuthLedger };

export const BACKEND_KEY = "bakdaeng:backend:v1";
export const OFFLINE = "Bak-Daeng (Kaggle Heavy Solver 30GB) is currently offline. Please start the Kaggle Runner notebook.";
const headers = { "Cache-Control": "no-store", "X-Content-Type-Options": "nosniff" };
const modernVersion = "2026-07-28";
const legacyVersions = ["2025-11-25", "2025-06-18", "2025-03-26"];
const supportedVersions = [modernVersion, ...legacyVersions];
const bridgeVersion = "2025-03-26";
const versionKey = "io.modelcontextprotocol/protocolVersion";
const serverInfoKey = "io.modelcontextprotocol/serverInfo";
const serverInfo = { name: "bak-daeng-mcp-gatekeeper", title: "Bak-Daeng MCP Gatekeeper", version: "1.0.0" };
const capabilities = { tools: { listChanged: false } };
const instructions = "Personal NLHE post-session solver. Kaggle Runner must be online for tools.";
const discoveryCache = { ttlMs: 0, cacheScope: "private" };
const isObject = (x) => x !== null && typeof x === "object" && !Array.isArray(x);
function rpcOk(id, result, modern) {
  return json({ jsonrpc: "2.0", id, result: modern ? {
    ...result, resultType: "complete", _meta: { [serverInfoKey]: serverInfo },
  } : result });
}
function rpcError(id, code, message, status = 200, data) {
  return json({ jsonrpc: "2.0", id, error: { code, message, ...(data === undefined ? {} : { data }) } }, status);
}
function toolHeader(name) {
  if (!name?.startsWith("=?base64?") || !name.endsWith("?=")) return name;
  const encoded = name.slice(9, -2);
  if (encoded.length > 1024 || !/^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/.test(encoded)) return null;
  try { return new TextDecoder("utf-8", { fatal: true }).decode(Uint8Array.from(atob(encoded), c => c.charCodeAt(0))); }
  catch { return null; }
}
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

async function boundedJSON(request, limit, checkContentEncoding = true) {
  if (request.headers.get("content-type")?.split(";")[0].trim().toLowerCase() !== "application/json" ||
      (checkContentEncoding && ![null, "identity"].includes(request.headers.get("content-encoding")))) throw new BadBody(415);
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

function unavailable(message, modern) {
  if (!Object.hasOwn(message, "id")) return new Response(null, { status: 503, headers });
  if (message.method === "tools/call") {
    return rpcOk(message.id, { isError: true, content: [{ type: "text", text: OFFLINE }] }, modern);
  }
  return rpcError(message.id, -32000, OFFLINE);
}

async function mcp(request, env, origin, proxyFetch) {
  // Only server-to-server requests; keep the existing Origin and OAuth checks.
  if (request.headers.has("origin")) return json({ error: "Forbidden" }, 403);
  if (!await authorized(request, env, origin)) {
    return json({ error: "Unauthorized" }, 401, {
      "WWW-Authenticate": `Bearer resource_metadata="${origin}/.well-known/oauth-protected-resource/mcp"`,
    });
  }
  if (request.method !== "POST") return method("POST"); // No SSE stream or session lifecycle.
  const { raw, parsed } = await boundedJSON(request, 1024 * 1024);
  if (!isObject(parsed) || parsed.jsonrpc !== "2.0" || typeof parsed.method !== "string" || !parsed.method ||
      (Object.hasOwn(parsed, "id") && !(typeof parsed.id === "string" || Number.isSafeInteger(parsed.id)))) {
    return rpcError(null, -32600, "Invalid Request", 400);
  }
  const hasId = Object.hasOwn(parsed, "id");
  const { method: rpcMethod, id = null } = parsed;
  const params = parsed.params ?? {};
  if (parsed.params !== undefined && !isObject(parsed.params)) return rpcError(id, -32602, "Invalid params", 400);
  const bodyVersion = isObject(params._meta) ? params._meta[versionKey] : undefined;
  const headerVersion = request.headers.get("mcp-protocol-version");
  const modern = bodyVersion !== undefined || headerVersion === modernVersion || rpcMethod === "server/discover";
  if (modern && (!bodyVersion || bodyVersion !== headerVersion || request.headers.get("mcp-method") !== rpcMethod ||
      (rpcMethod === "tools/call" && (typeof params.name !== "string" || toolHeader(request.headers.get("mcp-name")) !== params.name)))) {
    return rpcError(id, -32020, "MCP metadata header mismatch", 400);
  }
  if (modern ? bodyVersion !== modernVersion : (headerVersion !== null && !legacyVersions.includes(headerVersion))) {
    return rpcError(id, -32022, "Unsupported MCP version", 400, { supported: supportedVersions, requested: headerVersion });
  }
  if (!hasId) return new Response(null, { status: rpcMethod.startsWith("notifications/") ? 202 : 400, headers });

  if (rpcMethod === "server/discover") {
    return rpcOk(id, { supportedVersions, capabilities, instructions, ...discoveryCache }, true);
  }
  if (rpcMethod === "initialize") {
    if (!modern && typeof params.protocolVersion !== "string") return rpcError(id, -32602, "Missing protocolVersion", 400);
    const protocolVersion = modern ? modernVersion : (legacyVersions.find(v => v === params.protocolVersion) ?? legacyVersions[0]);
    return rpcOk(id, { protocolVersion, serverInfo, capabilities, instructions }, modern);
  }
  if (rpcMethod === "ping") return rpcOk(id, {}, modern);
  const tool = rpcMethod === "tools/list" || rpcMethod === "tools/call";
  if (!tool && modern) return rpcError(id, -32601, "Method not found", 404);

  const saved = await env.SOLVER_KV.get(BACKEND_KEY, "json");
  const backend = backendOrigin(saved?.backend_url);
  if (!backend || typeof env.INTERNAL_BRIDGE_SECRET !== "string" || env.INTERNAL_BRIDGE_SECRET.length < 32) {
    return unavailable(parsed, modern);
  }
  const upstreamHeaders = {
    Accept: "application/json, text/event-stream",
    "Content-Type": "application/json",
    "X-Bridge-Secret": env.INTERNAL_BRIDGE_SECRET,
  };
  if (tool || headerVersion) upstreamHeaders["MCP-Protocol-Version"] = tool ? bridgeVersion : headerVersion;
  let body = raw;
  if (modern) {
    // Forward the legacy JSON-RPC method, not the client's modern MCP transport metadata.
    const { _meta, ...legacyParams } = params;
    body = JSON.stringify({ jsonrpc: "2.0", id, method: rpcMethod, params: legacyParams });
  }
  let upstream;
  try {
    upstream = await proxyFetch(backend + "/mcp", {
      method: "POST", headers: upstreamHeaders, body, redirect: "manual",
      signal: AbortSignal.timeout(35_000),
    });
  } catch { return unavailable(parsed, modern); }
  if (upstream.status >= 500 || (upstream.status >= 300 && upstream.status < 400) || upstream.status === 403) {
    if (upstream.body) void upstream.body.cancel().catch(() => {});
    return unavailable(parsed, modern);
  }
  const contentType = upstream.headers.get("content-type")?.split(";")[0].trim();
  if (contentType !== "application/json") {
    if (upstream.body) void upstream.body.cancel().catch(() => {});
    return unavailable(parsed, modern);
  }
  if (!modern) return new Response(upstream.body, {
    status: upstream.status,
    headers: { ...headers, "Content-Type": "application/json" },
  });
  try {
    const { parsed: reply } = await boundedJSON(upstream, 4 * 1024 * 1024, false);
    if (!isObject(reply) || reply.jsonrpc !== "2.0" || reply.id !== id ||
        Object.hasOwn(reply, "error") === Object.hasOwn(reply, "result")) return unavailable(parsed, true);
    if (isObject(reply.error) && Number.isInteger(reply.error.code) && typeof reply.error.message === "string") {
      return rpcError(id, reply.error.code, reply.error.message, upstream.status, reply.error.data);
    }
    if (!upstream.ok || !isObject(reply.result)) return unavailable(parsed, true);
    return rpcOk(id, { ...reply.result, ...(rpcMethod === "tools/list" ? discoveryCache : {}) }, true);
  } catch { return unavailable(parsed, true); }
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
