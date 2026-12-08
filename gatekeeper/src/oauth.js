// SPDX-License-Identifier: AGPL-3.0-or-later
const utf8 = new TextEncoder();
const decoder = () => new TextDecoder("utf-8", {fatal: true});
const CODE_TTL = 300;
const ACCESS_TTL = 3600;
const REFRESH_TTL = 30 * 24 * 3600;
const SCOPE = "solver";
const MAX_FORM_BYTES = 16384;
const MAX_STATE_LENGTH = 4096;
// Leave room in the form body for the signature and URL-encoded passcode.
const MAX_TICKET_LENGTH = 14500;
const GOOGLE_CALLBACKS = new Set([
  "oauth-redirect.googleusercontent.com",
  "oauth-redirect-sandbox.googleusercontent.com",
  "oauth-redirect-test.googleusercontent.com",
]);
const OPAQUE = /^[A-Za-z0-9_-]{43}$/;
const CSRF_COOKIE = "__Host-bakdaeng_csrf";

const headers = {
  "Cache-Control": "no-store",
  "Pragma": "no-cache",
  "Referrer-Policy": "no-referrer",
  "X-Content-Type-Options": "nosniff",
};

function json(value, status = 200, more = {}) {
  return Response.json(value, {status, headers: {...headers, ...more}});
}

function plain(message, status, more = {}) {
  return new Response(message, {status, headers: {...headers, ...more,
    "Content-Type": "text/plain; charset=utf-8"}});
}

function invalid(error, status = 400, more) {
  return json({error}, status, more);
}

function b64(bytes) {
  return btoa(String.fromCharCode(...bytes)).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

function unb64(value) {
  return Uint8Array.from(atob(value.replace(/-/g, "+").replace(/_/g, "/")), x => x.charCodeAt(0));
}

function random() {
  return b64(crypto.getRandomValues(new Uint8Array(32)));
}

async function sha(value) {
  return b64(new Uint8Array(await crypto.subtle.digest("SHA-256", utf8.encode(value))));
}

async function matches(a, b) {
  if (typeof a !== "string" || typeof b !== "string" || a.length > 1024 || b.length > 1024) return false;
  const [left, right] = await Promise.all([sha(a), sha(b)]);
  let diff = 0;
  for (let i = 0; i < left.length; i++) diff |= left.charCodeAt(i) ^ right.charCodeAt(i);
  return diff === 0;
}

async function signed(text, env) {
  const key = await crypto.subtle.importKey("raw", utf8.encode(env.OAUTH_CLIENT_SECRET),
    {name: "HMAC", hash: "SHA-256"}, false, ["sign"]);
  return b64(new Uint8Array(await crypto.subtle.sign("HMAC", key, utf8.encode(text))));
}

function registeredCallback(env) {
  const value = env.GEMINI_REDIRECT_URI;
  if (typeof value !== "string" || value.length > 2048 || /[\s#]/.test(value)
      || !value.startsWith("https://")) return null;
  try {
    const url = new URL(value);
    if (url.href !== value || url.username || url.password || url.port
        || !GOOGLE_CALLBACKS.has(url.hostname) || !/^\/(?:r|a)\/.+/.test(url.pathname)) return null;
    return value;
  } catch {
    return null;
  }
}

function configured(env) {
  return typeof env.OAUTH_CLIENT_ID === "string" && /^[!-~]{1,256}$/.test(env.OAUTH_CLIENT_ID)
    && typeof env.OAUTH_CLIENT_SECRET === "string" && /^[!-~]{16,512}$/.test(env.OAUTH_CLIENT_SECRET)
    && typeof env.OWNER_PASSCODE === "string" && /^[ -~]{16,512}$/.test(env.OWNER_PASSCODE)
    && registeredCallback(env) !== null && Boolean(env.OAUTH_LEDGER && env.SOLVER_KV);
}

function retrievalResource(origin) {
  return origin + "/mcp";
}

async function epoch(env, origin) {
  // Rotation of either secret or the exact registered callback invalidates existing grants.
  return sha(JSON.stringify([origin, env.OAUTH_CLIENT_ID, env.OAUTH_CLIENT_SECRET,
    env.OWNER_PASSCODE, env.GEMINI_REDIRECT_URI]));
}

function validation(params, env, origin) {
  const redirect = registeredCallback(env);
  const resource = retrievalResource(origin);
  const state = params.get("state");
  const challenge = params.get("code_challenge");
  return params.get("response_type") === "code"
    && params.get("client_id") === env.OAUTH_CLIENT_ID
    && redirect !== null && params.get("redirect_uri") === redirect
    && params.get("code_challenge_method") === "S256" && OPAQUE.test(challenge ?? "")
    && (!params.has("resource") || params.get("resource") === resource)
    && (!params.get("scope") || params.get("scope") === SCOPE)
    && (state === null || state.length <= MAX_STATE_LENGTH)
    ? {redirect, resource, challenge, state} : null;
}

function unique(params) {
  return Array.from(params.keys()).length === new Set(params.keys()).size;
}

async function form(request) {
  const mime = (request.headers.get("Content-Type") ?? "").split(";", 1)[0].trim().toLowerCase();
  if (mime !== "application/x-www-form-urlencoded" || !request.body) return null;
  let size = 0;
  let data = "";
  const reader = request.body.getReader();
  const decode = decoder();
  try {
    while (true) {
      const {done, value} = await reader.read();
      if (done) break;
      size += value.length;
      if (size > MAX_FORM_BYTES) {
        await reader.cancel();
        return null;
      }
      data += decode.decode(value, {stream: true});
    }
    data += decode.decode();
    const params = new URLSearchParams(data);
    return unique(params) ? params : null;
  } catch {
    return null;
  } finally {
    reader.releaseLock();
  }
}

const htmlescape = (s) => s.replace(/[&<>"']/g, c =>
  ({"&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;"})[c]);

function consentPage(data, signature, callback, csrf) {
  const action = "/oauth/authorize";
  const page = '<!DOCTYPE html><html lang="th"><meta charset="utf-8">'
    + '<meta name="viewport" content="width=device-width,initial-scale=1">'
    + '<title>Bak-Daeng MCP Gatekeeper</title><main><h1>Bak-Daeng MCP Gatekeeper</h1>'
    + '<p>อนุญาตให้ Gemini ใช้งานบักแดงด้วยรหัสเจ้าของ</p>'
    + '<form method="post" action="' + action + '">'
    + '<input type="hidden" name="ticket" value="' + htmlescape(data) + '">'
    + '<input type="hidden" name="signature" value="' + htmlescape(signature) + '">'
    + '<label>รหัสเจ้าของ <input name="passcode" type="password" minlength="16" maxlength="512" '
    + 'autocomplete="current-password" required autofocus></label> <button type="submit">อนุญาต</button>'
    + '</form></main></html>';
  return new Response(page, {headers: {...headers, "Content-Type": "text/html; charset=utf-8",
    "Referrer-Policy": "same-origin",
    "Content-Security-Policy": "default-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self' "
      + new URL(callback).origin,
    "X-Frame-Options": "DENY",
    "Set-Cookie": CSRF_COOKIE + "=" + csrf + "; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=" + CODE_TTL,
  }});
}

async function ledger(env, command) {
  const binding = env.OAUTH_LEDGER;
  const res = await binding.get(binding.idFromName("bakdaeng-oauth")).fetch("https://oauth-ledger.internal/", {
    method: "POST", body: JSON.stringify(command),
    headers: {"Content-Type": "application/json"},
  });
  if (!res.ok) throw new Error("OAuth ledger unavailable");
  return res.json();
}

async function authorize(request, env, origin, url) {
  if (!registeredCallback(env)) return plain("Gemini callback URL is not configured", 503);
  if (!configured(env)) return plain("OAuth is not configured", 503);
  if (request.method === "GET") {
    if (url.search.length > MAX_FORM_BYTES || !unique(url.searchParams)) return plain("Invalid authorization request", 400);
    const grant = validation(url.searchParams, env, origin);
    if (!grant) return plain("Invalid authorization request", 400);
    const csrf = random();
    const expires = Date.now() + CODE_TTL * 1000;
    const ticket = b64(utf8.encode(JSON.stringify({grant, csrf, expires})));
    if (ticket.length > MAX_TICKET_LENGTH) return plain("Invalid authorization request", 400);
    return consentPage(ticket, await signed(ticket, env), grant.redirect, csrf);
  }
  if (request.method !== "POST") return plain("Method Not Allowed", 405, {Allow: "GET, POST"});
  if (request.headers.has("Origin") && request.headers.get("Origin") !== origin) return plain("Forbidden", 403);
  const params = await form(request);
  const ticket = params?.get("ticket") ?? "";
  if (ticket.length > MAX_TICKET_LENGTH || !/^[A-Za-z0-9_-]+$/.test(ticket)
    || !await matches(params.get("signature"), await signed(ticket, env))) {
    return plain("Invalid or expired approval form", 403);
  }
  let decoded;
  try {
    decoded = JSON.parse(decoder().decode(unb64(ticket)));
  } catch {
    return plain("Invalid or expired approval form", 403);
  }
  const csrf = (request.headers.get("Cookie") ?? "").split(";")
    .map(x => x.trim()).filter(x => x.startsWith(CSRF_COOKIE + "="));
  if (decoded.expires <= Date.now() || csrf.length !== 1
      || !await matches(csrf[0].slice(CSRF_COOKIE.length + 1), decoded.csrf)
      || decoded.grant.redirect !== registeredCallback(env)
      || decoded.grant.resource !== retrievalResource(origin)) {
    return plain("Invalid or expired approval form", 403);
  }
  const ip = request.headers.get("CF-Connecting-IP") || "unavailable";
  const allowAttempt = await ledger(env, {op: "rate", ip: await sha(ip)});
  if (!allowAttempt.ok) return plain("Too many attempts. Try again in five minutes.", 429,
    {"Retry-After": "300"});
  if (!await matches(params.get("passcode"), env.OWNER_PASSCODE)) {
    return plain("Wrong owner passcode. Go back and try again.", 403);
  }
  const code = random();
  const {redirect, resource, challenge, state} = decoded.grant;
  const client = await epoch(env, origin);
  const key = "code:" + await sha(code);
  const issued = await ledger(env, {op: "issue", key, record: {redirect, resource, challenge, client}});
  if (!issued.ok) return plain("Authorization unavailable", 503);
  const callback = new URL(redirect);
  callback.searchParams.set("code", code);
  if (state !== null) callback.searchParams.set("state", state);
  // A link starts a fresh navigation, outside the consent form's redirect chain.
  const approved = '<!DOCTYPE html><html lang="th"><meta charset="utf-8">'
    + '<meta name="viewport" content="width=device-width,initial-scale=1">'
    + '<title>Bak-Daeng MCP Gatekeeper</title><main><h1>อนุญาตแล้ว</h1>'
    + '<p><a rel="noreferrer" href="' + htmlescape(callback.toString())
    + '">กลับไป Gemini / Return to Gemini</a></p></main></html>';
  return new Response(approved, {headers: {...headers, "Content-Type": "text/html; charset=utf-8",
    "Content-Security-Policy": "default-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'",
    "X-Frame-Options": "DENY",
    "Set-Cookie": CSRF_COOKIE + "=; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=0"}});
}

function basicCredentials(value) {
  const match = /^Basic ([A-Za-z0-9+/]+={0,2})$/i.exec(value ?? "");
  if (!match || match[1].length > 3072) return null;
  try {
    const pair = atob(match[1]);
    const separator = pair.indexOf(":");
    if (separator < 0) return null;
    const decode = (s) => decodeURIComponent(s.replace(/\+/g, " "));
    return [decode(pair.slice(0, separator)), decode(pair.slice(separator + 1))];
  } catch {
    return null;
  }
}

async function token(request, env, origin, revoke = false) {
  if (request.method !== "POST") return plain("Method Not Allowed", 405, {Allow: "POST"});
  if (!configured(env)) return invalid("temporarily_unavailable", 503);
  const params = await form(request);
  if (!params) return invalid("invalid_request");
  const auth = request.headers.get("Authorization");
  if (auth && (params.has("client_id") || params.has("client_secret"))) return invalid("invalid_request");
  const creds = auth ? basicCredentials(auth) : [params.get("client_id"), params.get("client_secret")];
  if (!creds || !await matches(creds[0], env.OAUTH_CLIENT_ID) || !await matches(creds[1], env.OAUTH_CLIENT_SECRET)) {
    return invalid("invalid_client", 401, {"WWW-Authenticate": 'Basic realm="Bak-Daeng OAuth"'});
  }
  const resource = retrievalResource(origin);
  if (params.has("resource") && params.get("resource") !== resource) return invalid("invalid_target");
  if (params.get("scope") && params.get("scope") !== SCOPE) return invalid("invalid_scope");
  const client = await epoch(env, origin);
  if (revoke) {
    const supplied = params.get("token") ?? "";
    if (OPAQUE.test(supplied)) {
      const key = await sha(supplied);
      await ledger(env, {op: "revoke", key, client, resource});
    }
    return new Response(null, {status: 200, headers});
  }
  const protocol = params.get("grant_type");
  let grant;
  if (protocol === "authorization_code") {
    const code = params.get("code") ?? "";
    const verifier = params.get("code_verifier") ?? "";
    const redirect = params.get("redirect_uri");
    if (!OPAQUE.test(code) || !/^[A-Za-z0-9._~-]{43,128}$/.test(verifier)
      || redirect !== registeredCallback(env)) return invalid("invalid_grant");
    grant = {key: "code:" + await sha(code), challenge: await sha(verifier), redirect};
  } else if (protocol === "refresh_token") {
    const refresh = params.get("refresh_token") ?? "";
    if (!OPAQUE.test(refresh)) return invalid("invalid_grant");
    grant = {key: "refresh:" + await sha(refresh)};
  } else {
    return invalid("unsupported_grant_type");
  }
  // Gemini's Persistent Linking requires reuse of the same refresh token.
  const access = random();
  const refresh = protocol === "refresh_token" ? params.get("refresh_token") : random();
  const accessKey = "access:" + await sha(access), refreshKey = "refresh:" + await sha(refresh);
  const result = await ledger(env, {op: "exchange", grant, client, resource, accessKey, refreshKey});
  if (!result.ok) return invalid("invalid_grant");
  return json({access_token: access, token_type: "Bearer", expires_in: ACCESS_TTL,
    refresh_token: refresh, scope: SCOPE});
}

export async function authorized(request, env, origin) {
  const bearer = /^Bearer ([A-Za-z0-9_-]{43})$/i.exec(request.headers.get("Authorization") ?? "");
  if (!bearer || !configured(env)) return false;
  try {
    const result = await ledger(env, {op: "check", key: "access:" + await sha(bearer[1]),
      client: await epoch(env, origin), resource: retrievalResource(origin)});
    return result.ok === true;
  } catch {
    return false;
  }
}

export async function oauth(request, env, origin) {
  const url = new URL(request.url);
  try {
    if (url.pathname === "/.well-known/oauth-protected-resource" ||
      url.pathname === "/.well-known/oauth-protected-resource/mcp") {
      if (request.method !== "GET") return plain("Method Not Allowed", 405, {Allow: "GET"});
      return json({resource: retrievalResource(origin), authorization_servers: [origin],
        bearer_methods_supported: ["header"], scopes_supported: [SCOPE]}, 200,
      {"Access-Control-Allow-Origin": "*"});
    }
    if (url.pathname === "/.well-known/oauth-authorization-server") {
      if (request.method !== "GET") return plain("Method Not Allowed", 405, {Allow: "GET"});
      return json({issuer: origin, authorization_endpoint: origin + "/oauth/authorize",
        token_endpoint: origin + "/oauth/token", revocation_endpoint: origin + "/oauth/revoke",
        revocation_endpoint_auth_methods_supported: ["client_secret_basic", "client_secret_post"],
        response_types_supported: ["code"],
        grant_types_supported: ["authorization_code", "refresh_token"],
        code_challenge_methods_supported: ["S256"], token_endpoint_auth_methods_supported:
          ["client_secret_basic", "client_secret_post"], scopes_supported: [SCOPE]}, 200,
      {"Access-Control-Allow-Origin": "*"});
    }
    if (url.pathname === "/oauth/authorize") return await authorize(request, env, origin, url);
    if (url.pathname === "/oauth/token") return await token(request, env, origin);
    if (url.pathname === "/oauth/revoke") return await token(request, env, origin, true);
    return null;
  } catch {
    return invalid("temporarily_unavailable", 503);
  }
}

// The DO is the sole authority for validity and atomic one-time exchange. KV stores
// expiry-bound hashed-key mirrors, never the presented code or bearer token itself.
// This design does not permit stale KV reads to resurrect consumed credentials.
export class OAuthLedger {
  constructor(state, env) {
    this.storage = state.storage;
    this.sql = state.storage.sql;
    this.kv = env.SOLVER_KV;
    this.sql.exec("CREATE TABLE IF NOT EXISTS grants (id TEXT PRIMARY KEY, data TEXT NOT NULL, expires INTEGER NOT NULL)");
    this.sql.exec("CREATE INDEX IF NOT EXISTS grants_expiry ON grants(expires)");
  }

  read(id, now) {
    const row = this.sql.exec("SELECT data FROM grants WHERE id = ? AND expires > ?", id, now).toArray()[0];
    return row ? JSON.parse(row.data) : null;
  }

  put(id, data, now, ttl) {
    this.sql.exec("INSERT OR REPLACE INTO grants (id, data, expires) VALUES (?, ?, ?)",
      id, JSON.stringify(data), now + ttl * 1000);
  }

  drop(id) {
    this.sql.exec("DELETE FROM grants WHERE id = ?", id);
  }

  async alarm() {
    const now = Date.now();
    this.sql.exec("DELETE FROM grants WHERE expires <= ?", now);
    const next = this.sql.exec("SELECT min(expires) AS next FROM grants").toArray()[0]?.next;
    if (next !== null && next !== undefined) await this.ensureAlarm(next);
  }

  // DO storage calls are input-gated. In particular, two concurrent mutations
  // cannot interleave between getAlarm and setAlarm to skip the earlier expiry.
  async ensureAlarm(time) {
    const current = await this.storage.getAlarm();
    if (current === null || time < current) await this.storage.setAlarm(time);
  }

  async fetch(request) {
    if (request.method !== "POST" || new URL(request.url).pathname !== "/") return json({ok: false}, 404);
    const command = await request.json();
    const now = Date.now();
    switch (command.op) {
      case "rate": {
        const permitted = this.storage.transactionSync(() => {
          const key = "rate:" + command.ip;
          const shared = "rate:all";
          const context = this.read(key, now) ?? {count: 0, first: now};
          const global = this.read(shared, now) ?? {count: 0, first: now};
          if (context.count >= 5 || global.count >= 60) return false;
          this.put(key, {...context, count: context.count + 1}, context.first, CODE_TTL);
          this.put(shared, {...global, count: global.count + 1}, global.first, CODE_TTL);
          return true;
        });
        if (permitted) await this.ensureAlarm(now + CODE_TTL * 1000);
        return json({ok: permitted});
      }
      case "issue":
        this.put(command.key, command.record, now, CODE_TTL);
        await this.ensureAlarm(now + CODE_TTL * 1000);
        await this.mirror(command.key, command.record, CODE_TTL);
        return json({ok: true});
      case "check": {
        const record = this.read(command.key, now);
        return json({ok: Boolean(record && record.client === command.client &&
          record.resource === command.resource && this.read(record.refreshKey, now))});
      }
      case "revoke": return await this.revoke(command, now);
      case "exchange": return await this.exchange(command, now);
      default: return json({ok: false}, 400);
    }
  }

  mirror(key, data, ttl) {
    return this.kv.put("oauth:" + key, JSON.stringify(data), {expirationTtl: ttl});
  }

  async revoke(command, now) {
    const keys = this.storage.transactionSync(() => {
      const refreshKey = "refresh:" + command.key;
      const accessKey = "access:" + command.key;
      const access = this.read(accessKey, now);
      const key = access?.refreshKey ?? refreshKey;
      const record = this.read(key, now);
      if (!record || record.client !== command.client || record.resource !== command.resource) return [];
      this.drop(accessKey);
      this.drop(key);
      return [accessKey, key];
    });
    await Promise.all(keys.map(key => this.kv.delete("oauth:" + key)));
    return json({ok: true});
  }

  async exchange(command, now) {
    const {grant, client, resource, accessKey, refreshKey} = command;
    const access = {client, resource, refreshKey};
    const fromCode = grant.key.startsWith("code:");
    const refresh = {client, resource};
    const result = this.storage.transactionSync(() => {
      const pending = this.read(grant.key, now);
      if (!pending || pending.client !== client || pending.resource !== resource) return null;
      if (fromCode && (pending.challenge !== grant.challenge || pending.redirect !== grant.redirect)) return null;
      if (fromCode) this.drop(grant.key);
      this.put(accessKey, access, now, ACCESS_TTL);
      // KV limits same-key updates; throttle only the non-authoritative mirror.
      const updateMirror = fromCode || !pending.mirroredAt || now - pending.mirroredAt >= 60000;
      this.put(refreshKey, {...refresh, mirroredAt: updateMirror ? now : pending.mirroredAt},
        now, REFRESH_TTL);
      return {updateMirror};
    });
    if (!result) return json({ok: false});
    await this.ensureAlarm(now + ACCESS_TTL * 1000);
    const writes = [this.mirror(accessKey, access, ACCESS_TTL)];
    if (result.updateMirror) writes.push(this.mirror(refreshKey, refresh, REFRESH_TTL));
    if (fromCode) writes.push(this.kv.delete("oauth:" + grant.key));
    await Promise.all(writes);
    return json({ok: true});
  }
}
