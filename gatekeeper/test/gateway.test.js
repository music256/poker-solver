// SPDX-License-Identifier: AGPL-3.0-or-later
import test from "node:test";
import assert from "node:assert/strict";
import { createHash, randomBytes } from "node:crypto";
import { Miniflare, convertV4MiniflareOptions } from "miniflare";
import { BACKEND_KEY, OFFLINE, backendOrigin } from "../src/index.js";

const origin = "https://gatekeeper.test-account.workers.dev";
const backend = "https://example-kaggle.trycloudflare.com";
const redirect = "https://oauth-redirect.googleusercontent.com/r/test-only";
const fakeSecret = () => randomBytes(24).toString("hex");

test("accepts only an HTTPS Quick Tunnel origin", () => {
  assert.equal(backendOrigin(backend + "/"), backend);
  for (const rejected of [backend + "/mcp", backend + "?x=1", backend + "#a", backend + ":443",
    backend + ".example.net", "https://other@sample.trycloudflare.com", "http://example-kaggle.trycloudflare.com"]) {
    assert.equal(backendOrigin(rejected), null);
  }
});

test("workerd: owner OAuth, registration, isolated auth headers and offline result", async (t) => {
  const secret = fakeSecret(), passcode = fakeSecret(), clientSecret = fakeSecret();
  let outcome = "normal";
  let forwarded = 0;
  const mf = new Miniflare(convertV4MiniflareOptions({
    modules: [{ type: "ESModule", path: "src/worker.js" }, { type: "ESModule", path: "src/index.js" }, { type: "ESModule", path: "src/oauth.js" }], compatibilityDate: "2026-12-03",
    durableObjects: { OAUTH_LEDGER: { className: "OAuthLedger", useSQLite: true } },
    kvNamespaces: ["SOLVER_KV"],
    bindings: {
      PUBLIC_ORIGIN: origin, GEMINI_REDIRECT_URI: redirect, OAUTH_CLIENT_ID: "test-only-client",
      OAUTH_CLIENT_SECRET: clientSecret, OWNER_PASSCODE: passcode, INTERNAL_BRIDGE_SECRET: secret,
    },
    outboundService: async (req) => {
      forwarded++;
      assert.equal(req.url, backend + "/mcp");
      assert.equal(req.headers.get("x-bridge-secret"), secret);
      for (const header of ["authorization", "cookie", "origin", "x-other-secret", "mcp-session-id"]) {
        assert.equal(req.headers.get(header), null, header);
      }
      assert.equal(req.headers.get("mcp-protocol-version"), "2025-11-25");
      if (outcome === "offline") return new Response(null, { status: 502 });
      if (outcome === "redirect") return Response.redirect("https://example.test/no-follow", 307);
      const rpc = await req.json();
      return Response.json({ jsonrpc: "2.0", id: rpc.id, result: { tools: [] } });
    },
  }));
  t.after(() => mf.dispose());
  const request = (path, init) => mf.dispatchFetch(origin + path, init);
  for (const verb of ["GET", "POST", "DELETE"]) {
    const denied = await request("/mcp", { method: verb });
    assert.equal(denied.status, 401);
    assert.match(denied.headers.get("www-authenticate"), /oauth-protected-resource\/mcp/);
  }
  const meta = await request("/.well-known/oauth-protected-resource/mcp");
  assert.equal((await meta.json()).resource, origin + "/mcp");
  const auth = await request("/.well-known/oauth-authorization-server");
  assert.ok((await auth.json()).code_challenge_methods_supported.includes("S256"));

  const verifier = "V".repeat(43);
  const query = new URLSearchParams({
    response_type: "code", client_id: "test-only-client", redirect_uri: redirect,
    code_challenge: createHash("sha256").update(verifier).digest("base64url"),
    code_challenge_method: "S256", state: "expected-state", resource: origin + "/mcp",
  });
  const consent = await request("/oauth/authorize?" + query);
  assert.equal(consent.status, 200);
  const cookie = consent.headers.get("set-cookie").split(";")[0];
  const html = await consent.text();
  const input = (name) => html.match(new RegExp('name="' + name + '" value="([^"]+)"'))[1];
  const confirmed = await request("/oauth/authorize", {
    method: "POST", redirect: "manual", headers: { Cookie: cookie, Origin: origin },
    body: new URLSearchParams({ ticket: input("ticket"), signature: input("signature"), passcode }),
  });
  assert.equal(confirmed.status, 200);
  assert.equal(confirmed.headers.get("location"), null);
  const approvedHtml = await confirmed.text();
  const href = approvedHtml.match(/<a rel="noreferrer" href="([^"]+)">/);
  assert.ok(href);
  const redirectUrl = new URL(href[1].replaceAll("&amp;", "&"));
  assert.equal(redirectUrl.searchParams.get("state"), "expected-state");
  const tokenRequest = () => request("/oauth/token", {
    method: "POST",
    body: new URLSearchParams({ grant_type: "authorization_code", code: redirectUrl.searchParams.get("code"),
      client_id: "test-only-client", client_secret: clientSecret, redirect_uri: redirect,
      code_verifier: verifier,
    }),
  });
  const exchanged = await Promise.all([tokenRequest(), tokenRequest()]);
  assert.deepEqual(exchanged.map(x => x.status).sort(), [200, 400]);
  const bearer = (await exchanged.find(x => x.ok).json()).access_token;

  const send = (method, http = "POST") => request("/mcp", {
    method: http, headers: {
      Authorization: "Bearer " + bearer, "Content-Type": "application/json", Cookie: "ignored=1",
      "X-Other-Secret": "ignore", "MCP-Protocol-Version": "2025-11-25", "MCP-Session-Id": "unused",
    },
    ...(http === "POST" && { body: JSON.stringify({ jsonrpc: "2.0", id: 42, method }) }),
  });
  assert.equal((await send("ping", "GET")).status, 405);
  assert.equal((await send("ping", "DELETE")).status, 405);
  const notRegistered = await send("tools/call");
  assert.equal((await notRegistered.json()).result.content[0].text, OFFLINE);

  const register = (value, authorization) => request("/internal/register", {
    method: "POST", headers: { "Content-Type": "application/json",
      ...(authorization && { Authorization: "Bearer " + authorization }) },
    body: JSON.stringify({ backend_url: value }),
  });
  assert.equal((await register(backend)).status, 401);
  assert.equal((await register(backend + "/mcp", secret)).status, 400);
  assert.equal((await register(backend, secret)).status, 200);
  const kv = await mf.getKVNamespace("SOLVER_KV");
  assert.equal((await kv.get(BACKEND_KEY, "json")).backend_url, backend);

  assert.deepEqual((await (await send("tools/list")).json()).result, { tools: [] });
  outcome = "offline";
  const offline = await (await send("tools/call")).json();
  assert.equal(offline.id, 42);
  assert.equal(offline.result.isError, true);
  assert.equal(offline.result.content[0].text, OFFLINE);
  outcome = "redirect";
  assert.equal((await (await send("ping")).json()).error.message, OFFLINE);
  assert.equal(forwarded, 3);
});
