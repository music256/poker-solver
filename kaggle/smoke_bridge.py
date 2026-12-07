"""Exercise the real solver over its local HTTP transport; opens no tunnel."""
import asyncio
import secrets
import sys
from pathlib import Path

from aiohttp import ClientSession, web

from mcp_http_bridge import create_app


async def main():
    solver = str(Path(sys.argv[1]).resolve())
    secret = secrets.token_urlsafe(32)
    app = create_app(solver, secret.encode("ascii"))
    runner = web.AppRunner(app, access_log=None)
    await runner.setup()
    try:
        site = web.TCPSite(runner, "127.0.0.1", 0)
        await site.start()
        url = f"http://127.0.0.1:{runner.addresses[0][1]}"
        async with ClientSession() as client:
            async with client.get(url + "/health") as response:
                assert response.status == 200, response.status
            async with client.post(url + "/mcp", json={}) as response:
                assert response.status == 403, response.status
            headers = {"X-Bridge-Secret": secret, "Accept": "application/json, text/event-stream"}

            async def rpc(method, request_id=None, params=None):
                payload = {"jsonrpc": "2.0", "method": method}
                if request_id is not None:
                    payload["id"] = request_id
                if params is not None:
                    payload["params"] = params
                async with client.post(url + "/mcp", json=payload, headers=headers) as response:
                    assert response.status == (202 if request_id is None else 200), response.status
                    if request_id is not None:
                        body = await response.json()
                        assert body["id"] == request_id and "error" not in body, body
                        return body["result"]

            init = await rpc("initialize", 1, {"protocolVersion": "2025-11-25",
                "capabilities": {}, "clientInfo": {"name": "ci-smoke", "version": "1"}})
            headers["MCP-Protocol-Version"] = init["protocolVersion"]
            await rpc("notifications/initialized")
            tools = {x["name"]: x for x in (await rpc("tools/list", 2))["tools"]}
            desc = tools["solve_spot"]["description"]
            assert all(text in desc for text in ("High-RAM Cloud Solver", "AVX2 build", "cap_bb 3.0")), desc
            assert len(tools) == 6
            await rpc("ping", 3)
    finally:
        await runner.cleanup()
    print("Real MCP health, 403, initialize, tools/list, heavy metadata and ping passed (no tunnel).")


if __name__ == "__main__":
    asyncio.run(main())
