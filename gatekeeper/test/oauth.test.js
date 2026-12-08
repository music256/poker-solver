// SPDX-License-Identifier: AGPL-3.0-or-later
import assert from "node:assert/strict";
import {createHash} from "node:crypto";
import {DatabaseSync} from "node:sqlite";
import {test} from "node:test";
import {authorized, OAuthLedger, oauth} from "../src/oauth.js";

const origin = "https://bak-daeng.example.workers.dev";
const redirect = "https://oauth-redirect.googleusercontent.com/r/local-test";
const verifier = "local-mock-only-A2_~-.0123456789abcdefghijklmno";
const challenge = createHash("sha256").update(verifier).digest("base64url");

async function approvedCallback(response) {
  assert.equal(response.status, 200);
  assert.equal(response.headers.get("Location"), null);
  assert.equal(response.headers.get("Referrer-Policy"), "no-referrer");
  assert.match(response.headers.get("Set-Cookie"), /Max-Age=0/);
  const html = await response.text();
  const match = html.match(/<a rel="noreferrer" href="([^"]+)">กลับไป Gemini \/ Return to Gemini<\/a>/);
  assert.ok(match, "expected a manual link to Gemini");
  return new URL(match[1].replaceAll("&amp;", "&"));
}

function fixture() {
  const db = new DatabaseSync(":memory:");
  let alarm = null;
  const storage = {
    sql: {
      exec(query, ...args) {
        const statement = db.prepare(query);
        if (query.startsWith("SELECT")) return {toArray: () => statement.all(...args)};
        statement.run(...args);
      },
    },
    transactionSync(fn) {
      db.exec("BEGIN");
      try {
        const val = fn();
        db.exec("COMMIT");
        return val;
      } catch (cause) {
        db.exec("ROLLBACK");
        throw cause;
      }
    },
    async getAlarm() { return alarm; },
    async setAlarm(at) { alarm = at; },
  };
  const kv = new Map();
  const env = {
    OAUTH_CLIENT_ID: "test-bak-daeng",
    OAUTH_CLIENT_SECRET: "mock-client-secret-at-least-16",
    OWNER_PASSCODE: "mock-owner-secret-at-least-16",
    GEMINI_REDIRECT_URI: redirect,
    SOLVER_KV: {
      async put(key, value, options) { kv.set(key, {value, ...options}); },
      async delete(key) { kv.delete(key); },
    },
  };
  const ledger = new OAuthLedger({storage}, env);
  env.OAUTH_LEDGER = {
    idFromName(name) { return name; },
    get() { return {fetch: (url, opts) => ledger.fetch(new Request(url, opts))}; },
  };
  const request = (path, options) => oauth(new Request(origin + path, options), env, origin);
  const post = (path, body, headers = {}) => request(path, {
    method: "POST", body: new URLSearchParams(body), headers,
  });
  function authorizeParams(change = {}) {
    return new URLSearchParams({
      client_id: env.OAUTH_CLIENT_ID, response_type: "code", redirect_uri: redirect,
      state: "local-state", code_challenge_method: "S256", code_challenge: challenge, ...change,
    });
  }
  async function consent(change) {
    const get = await request("/oauth/authorize?" + authorizeParams(change));
    assert.equal(get.status, 200, await get.clone().text());
    assert.equal(get.headers.get("Referrer-Policy"), "same-origin");
    const content = await get.text();
    const field = (name) => content.match(new RegExp('name="' + name + '" value="([^"]+)"'))[1];
    return {body: {ticket: field("ticket"), signature: field("signature")},
      headers: {Origin: origin, Cookie: get.headers.get("Set-Cookie").split(";")[0]},
      csp: get.headers.get("Content-Security-Policy")};
  }
  async function code() {
    const {body, headers, csp} = await consent();
    assert.match(csp, /form-action 'self' https:\/\/oauth-redirect\.googleusercontent\.com/);
    const response = await post("/oauth/authorize", {...body, passcode: env.OWNER_PASSCODE}, headers);
    const location = await approvedCallback(response);
    assert.equal(location.origin + location.pathname, redirect);
    assert.equal(location.searchParams.get("state"), "local-state");
    const result = location.searchParams.get("code");
    assert.ok(result);
    assert.ok(Array.from(kv.keys()).every(key => !key.includes(result)));
    assert.ok(Array.from(kv.values()).some(record => record.expirationTtl === 300));
    return result;
  }
  const client = {client_id: env.OAUTH_CLIENT_ID, client_secret: env.OAUTH_CLIENT_SECRET};
  function exchange(code, extra = {}) {
    return post("/oauth/token", {grant_type: "authorization_code", code, redirect_uri: redirect,
      code_verifier: verifier, ...client, ...extra});
  }
  function refresh(value, extra = {}) {
    return post("/oauth/token", {grant_type: "refresh_token", refresh_token: value, ...client, ...extra});
  }
  const canUse = (value, audience = origin) => authorized(new Request(origin + "/mcp", {
    headers: {Authorization: "Bearer " + value},
  }), env, audience);
  return {env, db, kv, ledger, request, post, authorizeParams, consent, code, client, exchange, refresh, canUse};
}

test("metadata discoverable without configured secrets", async () => {
  const res = await oauth(new Request(origin + "/.well-known/oauth-protected-resource/mcp"), {}, origin);
  assert.deepEqual(await res.json(), {
    resource: origin + "/mcp", authorization_servers: [origin],
    bearer_methods_supported: ["header"], scopes_supported: ["solver"],
  });
  const as = await oauth(new Request(origin + "/.well-known/oauth-authorization-server"), {}, origin);
  const metadata = await as.json();
  assert.equal(metadata.issuer, origin);
  assert.deepEqual(metadata.code_challenge_methods_supported, ["S256"]);
  assert.equal(metadata.revocation_endpoint, origin + "/oauth/revoke");
});

test("requires exact registered Google callback, confidential client and PKCE", async () => {
  const f = fixture();
  for (const change of [{redirect_uri: redirect + "/else"}, {redirect_uri: "https://evil.example/r/local-test"},
    {client_id: "different"}, {code_challenge_method: "plain"}, {scope: "unknown"},
    {resource: origin + "/other"}]) {
    assert.equal((await f.request("/oauth/authorize?" + f.authorizeParams(change))).status, 400);
  }
  f.env.GEMINI_REDIRECT_URI = "https://oauth-redirect.googleusercontent.com/incorrect";
  assert.equal((await f.request("/oauth/authorize?" + f.authorizeParams())).status, 503);
});

test("requires valid CSRF cookie, origin, ticket and passcode; bounds failed attempts", async () => {
  const f = fixture();
  const {body, headers} = await f.consent();
  const good = {...body, passcode: f.env.OWNER_PASSCODE};
  assert.equal((await f.post("/oauth/authorize", good, {Origin: origin})).status, 403);
  assert.equal((await f.post("/oauth/authorize", good, {...headers, Origin: "https://evil.example"})).status, 403);
  assert.equal((await f.post("/oauth/authorize", good, {...headers, Origin: "null"})).status, 403);
  assert.equal((await f.post("/oauth/authorize", {...good, ticket: body.ticket + "a"}, headers)).status, 403);
  for (let i = 0; i < 5; i++)
    assert.equal((await f.post("/oauth/authorize", {...body, passcode: "incorrect"}, headers)).status, 403);
  assert.equal((await f.post("/oauth/authorize", good, headers)).status, 429);
  assert.equal(f.kv.size, 0);
});

test("code is one-time across concurrent exchanges; invalid verifier and client do not consume", async () => {
  const f = fixture();
  const code = await f.code();
  assert.equal((await f.exchange(code, {client_secret: "bad"})).status, 401);
  assert.equal((await f.exchange(code, {code_verifier: verifier + "x"})).status, 400);
  const out = await Promise.all([f.exchange(code), f.exchange(code)]);
  assert.deepEqual(out.map(x => x.status).sort(), [200, 400]);
  const token = await out.find(x => x.ok).json();
  assert.equal(token.token_type, "Bearer");
  assert.equal(token.expires_in, 3600);
  assert.ok(await f.canUse(token.access_token));
  assert.equal(await f.canUse(token.access_token, "https://unrelated.example"), false);
  assert.equal(await f.canUse(token.refresh_token), false);
  assert.equal(f.kv.size, 2);
  assert.ok(Array.from(f.kv.keys()).every(k => !k.includes(token.access_token) && !k.includes(token.refresh_token)));
  f.env.OWNER_PASSCODE = "changed-mock-owner-passcode";
  assert.equal(await f.canUse(token.access_token), false);
});

test("supports client_secret_basic, stable refresh token, fresh access, and revocation", async () => {
  const f = fixture();
  const code = await f.code();
  const basic = "Basic " + btoa(f.client.client_id + ":" + f.client.client_secret);
  const initial = await f.post("/oauth/token", {grant_type: "authorization_code", code,
    redirect_uri: redirect, code_verifier: verifier}, {Authorization: basic});
  assert.equal(initial.status, 200);
  const a = await initial.json();
  const b = await (await f.refresh(a.refresh_token)).json();
  assert.equal(a.refresh_token, b.refresh_token);
  assert.notEqual(a.access_token, b.access_token);
  assert.ok(await f.canUse(a.access_token));
  assert.ok(await f.canUse(b.access_token));
  assert.equal((await f.post("/oauth/revoke", {token: b.access_token, ...f.client})).status, 200);
  assert.equal(await f.canUse(a.access_token), false);
  assert.equal(await f.canUse(b.access_token), false);
  assert.equal((await f.refresh(a.refresh_token)).status, 400);
});

test("expired code and expired access never authorize; valid refresh can recover", async () => {
  const f = fixture();
  const code = await f.code();
  f.db.prepare("UPDATE grants SET expires = ? WHERE id LIKE 'code:%'").run(Date.now() - 1);
  assert.equal((await f.exchange(code)).status, 400);
  const a = await (await f.exchange(await f.code())).json();
  f.db.prepare("UPDATE grants SET expires = ? WHERE id LIKE 'access:%'").run(Date.now() - 1);
  assert.equal(await f.canUse(a.access_token), false);
  const b = await (await f.refresh(a.refresh_token)).json();
  assert.ok(await f.canUse(b.access_token));
});

test("round-trips long Gemini state and rejects state over 4096 characters", async () => {
  const f = fixture();
  for (const size of [1088, 4096]) {
    const state = "a".repeat(size - 4) + "+&=_";
    const {body, headers} = await f.consent({state});
    const result = await f.post("/oauth/authorize", {...body, passcode: f.env.OWNER_PASSCODE}, headers);
    assert.equal((await approvedCallback(result)).searchParams.get("state"), state);
  }
  const over = f.authorizeParams({state: "a".repeat(4097)});
  assert.equal((await f.request("/oauth/authorize?" + over)).status, 400);
});
