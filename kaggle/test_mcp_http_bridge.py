"""Local synthetic transport tests; no solver binary, secrets, or Cloudflare needed."""

import asyncio
import json
import os
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from aiohttp.test_utils import TestClient, TestServer

import mcp_http_bridge as bridge


FAKE_SOLVER = """import json
import os
import sys
import time

assert sys.argv[1:] == ["--mcp"]
assert "INTERNAL_BRIDGE_SECRET" not in os.environ
assert "WORKER_REGISTER_URL" not in os.environ
initialized = False
for line in sys.stdin:
    item = json.loads(line)
    method = item["method"]
    if method == "notifications/initialized":
        initialized = True
    if "id" not in item:
        continue
    rid = item["id"]
    if method == "debug/slow":
        time.sleep(2)
    if method == "debug/bad_id":
        rid = "unmatched"
    if method == "initialize":
        result = {"protocolVersion": item["params"]["protocolVersion"]}
    else:
        result = {"pid": os.getpid(), "initialized": initialized, "id": item["id"]}
    print(json.dumps({"jsonrpc": "2.0", "id": rid, "result": result}), flush=True)
"""


class BridgeTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        root = TemporaryDirectory()
        self.addCleanup(root.cleanup)
        path = Path(root.name) / "synthetic-solver"
        path.write_text(f"#!{sys.executable}\n{FAKE_SOLVER}", encoding="utf-8")
        path.chmod(0o700)
        self.headers = {
            "X-Bridge-Secret": "synthetic-test-key",
            "MCP-Protocol-Version": "2025-11-25",
            "Accept": "application/json, text/event-stream",
        }
        app = bridge.create_app(str(path), b"synthetic-test-key")
        self.client = TestClient(TestServer(app))
        self.addAsyncCleanup(self.client.close)
        with patch.dict(os.environ, {"INTERNAL_BRIDGE_SECRET": "synthetic-test-key",
                                     "WORKER_REGISTER_URL": "https://example.invalid"}):
            await self.client.start_server()

    async def rpc(self, method, request_id=None, **params):
        value = {"jsonrpc": "2.0", "method": method, "params": params}
        if request_id is not None:
            value["id"] = request_id
        return await self.client.post("/mcp", json=value, headers=self.headers)

    async def test_health_auth_methods_origin(self):
        health = await self.client.get("/health")
        self.assertEqual(await health.json(), {"status": "ok"})
        for method in ["GET", "HEAD", "OPTIONS", "POST", "DELETE"]:
            response = await self.client.request(method, "/mcp", data=b"bad body")
            self.assertEqual(response.status, 403)
        for headers in (
            {"X-Bridge-Secret": "wrong"},
            {"X-Bridge-Secret": "synthetic-test-key", "Origin": "http://127.0.0.1"},
            [("X-Bridge-Secret", "synthetic-test-key"), ("X-Bridge-Secret", "synthetic-test-key")],
        ):
            response = await self.client.post("/mcp", headers=headers, data=b"malformed")
            self.assertEqual(response.status, 403)
        for method in ["GET", "HEAD", "OPTIONS", "DELETE"]:
            response = await self.client.request(method, "/mcp", headers=self.headers)
            self.assertEqual(response.status, 405)
            self.assertEqual(response.headers["Allow"], "POST")

    async def test_validations_do_not_break_next_request(self):
        for body, wanted_status, expected_code in [
            (b'not-json', 400, -32700),
            (b'{"jsonrpc":"2.0","id":1,"id":2,"method":"ping"}', 400, -32700),
            (b'{"jsonrpc":"2.0","id":true,"method":"ping"}', 400, -32600),
            (b'{}', 400, -32600),
            (b'[]', 400, -32600),
            (json.dumps({"jsonrpc": "2.0", "method": "ping", "id": 1,
                         "params": {"value": "x" * bridge.REQUEST_LIMIT}}).encode(), 413, None),
        ]:
            response = await self.client.post(
                "/mcp", data=body, headers={**self.headers, "Content-Type": "application/json"},
            )
            self.assertEqual(response.status, wanted_status)
            if expected_code is not None:
                self.assertEqual((await response.json())["error"]["code"], expected_code)
        response = await self.client.post("/mcp", json={}, headers={
            **self.headers, "MCP-Protocol-Version": "2024-11-05",
        })
        self.assertEqual(response.status, 400)
        response = await self.client.post("/mcp", json={}, headers={
            **self.headers, "Content-Encoding": "gzip",
        })
        self.assertEqual(response.status, 415)
        self.assertEqual((await self.rpc("ping", 0)).status, 200)

    async def test_persistent_lifecycle_and_parallel_requests(self):
        response = await self.rpc("initialize", "init", protocolVersion="2025-11-25")
        self.assertEqual(response.status, 200)
        self.assertEqual((await response.json())["result"]["protocolVersion"], "2025-11-25")
        notification = await self.rpc("notifications/initialized")
        self.assertEqual(notification.status, 202)
        self.assertEqual(await notification.read(), b"")

        async def ask(rid):
            response = await self.rpc("tools/list", rid)
            self.assertEqual(response.status, 200)
            self.assertEqual(response.content_type, "application/json")
            self.assertEqual(response.headers["Cache-Control"], "no-store")
            self.assertNotIn("Mcp-Session-Id", response.headers)
            result = await response.json()
            self.assertEqual(result["id"], rid)
            self.assertEqual(result["result"]["id"], rid)
            self.assertTrue(result["result"]["initialized"])
            return result["result"]["pid"]

        pids = await asyncio.gather(*(ask(i) for i in range(12)))
        self.assertEqual(len(set(pids)), 1)
        self.assertEqual(await ask("same-child"), pids[0])

    async def test_bad_backend_reply_fails_closed(self):
        self.assertEqual((await self.rpc("debug/bad_id", "good-id")).status, 502)
        self.assertEqual((await self.client.get("/health")).status, 503)
        self.assertEqual((await self.rpc("ping", "next")).status, 503)

    async def test_backend_timeout_fails_closed(self):
        with patch.object(bridge, "REQUEST_TIMEOUT", 0.3):
            self.assertEqual((await self.rpc("debug/slow", "slow")).status, 504)
        self.assertEqual((await self.client.get("/health")).status, 503)
        self.assertEqual((await self.rpc("ping", "next")).status, 503)


if __name__ == "__main__":
    unittest.main()
