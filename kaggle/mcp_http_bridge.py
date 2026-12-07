"""Loopback MCP Streamable HTTP (JSON mode) for the Personal Solver STDIO server."""

import argparse
import asyncio
import hmac
import json
import os
from pathlib import Path

from aiohttp import web


# Rust accepts one JSON line (newline included) up to 1 MiB.
REQUEST_LIMIT = 1024 * 1024
RESPONSE_LIMIT = 32 * 1024 * 1024
PROTOCOLS = frozenset({"2025-03-26", "2025-06-18", "2025-11-25"})
REQUEST_TIMEOUT = 30
MAX_PENDING = 16


def reject_constant(value):
    raise ValueError(f"Invalid JSON constant: {value}")


def unique_object(pairs):
    obj = {}
    for key, value in pairs:
        if key in obj:
            raise ValueError("Duplicate JSON key")
        obj[key] = value
    return obj


def decode(raw):
    return json.loads(raw.decode("utf-8"), parse_constant=reject_constant,
                      object_pairs_hook=unique_object)


class StdioBridge:
    def __init__(self, solver, secret):
        self.solver = solver
        self.secret = secret
        self.process = None
        self.lock = asyncio.Lock()
        self.pending = 0
        self.failed = False
        self.exchanges = set()

    @property
    def ready(self):
        return not self.failed and self.process is not None and self.process.returncode is None

    async def start(self, _app):
        env = dict(os.environ)
        env.pop("INTERNAL_BRIDGE_SECRET", None)
        env.pop("WORKER_REGISTER_URL", None)
        self.process = await asyncio.create_subprocess_exec(
            self.solver, "--mcp", env=env, stdin=asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE, limit=RESPONSE_LIMIT,
        )

    async def stop(self, _app):
        self.failed = True
        active = tuple(self.exchanges)
        for task in active:
            task.cancel()
        await asyncio.gather(*active, return_exceptions=True)
        process = self.process
        if process is None or process.returncode is not None:
            return
        # STDIO EOF lets Rust cancel and join jobs before it exits. Reap even
        # if a malformed child fills stdout and never handles EOF.
        process.stdin.close()
        try:
            await asyncio.wait_for(process.communicate(), timeout=5)
        except asyncio.TimeoutError:
            if process.returncode is None:
                try:
                    process.kill()
                except ProcessLookupError:
                    pass
            await process.communicate()

    async def health(self, _request):
        if self.ready:
            return web.json_response({"status": "ok"})
        return web.json_response({"status": "unavailable"}, status=503)

    async def exchange(self, message, wire):
        # A connection can disappear after writing. Shield the entire transaction,
        # or the next call could read the abandoned request's reply.
        async with self.lock:
            if not self.ready:
                return web.Response(status=503, text="Solver unavailable")
            try:
                return await asyncio.wait_for(
                    self.write_and_read(message, wire), timeout=REQUEST_TIMEOUT,
                )
            except asyncio.TimeoutError:
                self.failed = True
                return web.Response(status=504, text="Solver response timed out")
            except (ConnectionError, OSError, ValueError, RecursionError):
                self.failed = True
                return web.Response(status=502, text="Invalid solver response")

    async def write_and_read(self, message, wire):
        self.process.stdin.write(wire)
        await self.process.stdin.drain()
        if "id" not in message:
            return web.Response(status=202)
        raw = await self.process.stdout.readline()
        if not raw.endswith(b"\n"):
            raise ValueError("Expected a complete STDIO response")
        data = decode(raw)
        if (not isinstance(data, dict) or data.get("jsonrpc") != "2.0"
                or type(data.get("id")) is not type(message["id"])
                or data.get("id") != message["id"]
                or ("result" in data) == ("error" in data)):
            raise ValueError("Expected a matching JSON-RPC response")
        return web.Response(body=raw, content_type="application/json",
                            headers={"Cache-Control": "no-store"})

    async def mcp(self, request):
        supplied = request.headers.getall("X-Bridge-Secret", [])
        if len(supplied) != 1 or not hmac.compare_digest(
                supplied[0].encode("utf-8", errors="surrogateescape"), self.secret
        ):
            return web.Response(status=403, text="Forbidden")
        # This bridge is for server-to-server traffic. No browser origin is
        # trusted, including localhost (DNS rebinding protection).
        if "Origin" in request.headers:
            return web.Response(status=403, text="Forbidden")
        if request.method != "POST":
            return web.Response(status=405, headers={"Allow": "POST"})
        version = request.headers.get("MCP-Protocol-Version")
        if version is not None and version not in PROTOCOLS:
            return web.Response(status=400, text="Unsupported MCP protocol version")
        if request.headers.get("Content-Encoding", "identity").lower() != "identity":
            return web.Response(status=415, text="Compressed requests are not supported")
        if request.content_type != "application/json":
            return web.Response(status=415, text="Expected application/json")
        if not self.ready:
            return web.Response(status=503, text="Solver unavailable")
        if self.pending >= MAX_PENDING:
            return web.Response(status=503, text="Bridge busy", headers={"Retry-After": "1"})

        self.pending += 1
        task = None
        try:
            raw = await asyncio.wait_for(request.read(), timeout=REQUEST_TIMEOUT)
            message = decode(raw)
            if (not isinstance(message, dict) or message.get("jsonrpc") != "2.0"
                    or not isinstance(message.get("method"), str)
                    or ("params" in message and not isinstance(message["params"], dict))
                    or ("id" in message and type(message["id"]) not in (int, str))):
                return rpc_error(-32600, "Invalid Request")
            wire = json.dumps(message, ensure_ascii=True, allow_nan=False,
                              separators=(",", ":")).encode("ascii") + b"\n"
            if len(wire) > REQUEST_LIMIT:
                return web.Response(status=413, text="MCP request too large")
            task = asyncio.create_task(self.exchange(message, wire))
            self.exchanges.add(task)
            task.add_done_callback(self.exchange_finished)
            return await asyncio.shield(task)
        except asyncio.TimeoutError:
            return web.Response(status=408, text="Request body timed out")
        except (ValueError, RecursionError):
            return rpc_error(-32700, "Parse error")
        finally:
            if task is None:
                self.release_slot()

    def exchange_finished(self, task):
        self.exchanges.discard(task)
        self.release_slot()

    def release_slot(self):
        self.pending -= 1


def rpc_error(code, message):
    return web.json_response(
        {"jsonrpc": "2.0", "id": None, "error": {"code": code, "message": message}},
        status=400,
        headers={"Cache-Control": "no-store"},
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--solver", required=True, type=Path, help="Path to the Linux solver binary")
    args = parser.parse_args()
    secret = os.environ.get("INTERNAL_BRIDGE_SECRET")
    if not secret or secret != secret.strip() or not secret.isascii() or not secret.isprintable():
        parser.error("Set INTERNAL_BRIDGE_SECRET to a nonempty printable ASCII secret")
    solver = args.solver.resolve()
    if not solver.is_file() or not os.access(solver, os.X_OK):
        parser.error("--solver must name an executable file")
    app = create_app(str(solver), secret.encode("ascii"))
    web.run_app(app, host="127.0.0.1", port=8787, access_log=None, print=None,
                shutdown_timeout=5)


def create_app(solver, secret):
    bridge = StdioBridge(solver, secret)
    app = web.Application(client_max_size=REQUEST_LIMIT,
                          handler_args={"auto_decompress": False})
    app.router.add_route("*", "/mcp", bridge.mcp)
    app.router.add_get("/health", bridge.health)
    app.on_startup.append(bridge.start)
    app.on_cleanup.append(bridge.stop)
    return app


if __name__ == "__main__":
    main()
