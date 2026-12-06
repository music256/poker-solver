"""Small STDIO client shared by the public and offline acceptance scripts."""

import json
import queue
import subprocess
import threading
import time


class McpClient:
    def __init__(self, executable, environment, cwd=None):
        self.process = subprocess.Popen(
            [str(executable), "--mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            text=True, encoding="utf-8", env=environment, cwd=cwd,
        )
        self.responses = queue.Queue()
        self.sequence = 0
        threading.Thread(target=self._read_stdout, daemon=True).start()

    def _read_stdout(self):
        for line in self.process.stdout:
            try:
                self.responses.put(json.loads(line))
            except ValueError:
                self.responses.put(RuntimeError("MCP stdout included a non-JSON line"))
        self.responses.put(EOFError("MCP stdout closed"))

    def __enter__(self):
        try:
            result = self.send("initialize", {
                "protocolVersion": "2025-11-25", "capabilities": {},
                "clientInfo": {"name": "phase4b-acceptance", "version": "1"},
            })
            assert result["serverInfo"]["version"] == "0.3.0"
            self.notify("notifications/initialized")
            return self
        except BaseException:
            self.__exit__(None, None, None)
            raise

    def __exit__(self, *_):
        self.process.stdin.close()
        try:
            self.process.wait(timeout=15)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait()
        self.process.stdout.close()

    def notify(self, method):
        self.process.stdin.write(json.dumps({"jsonrpc": "2.0", "method": method}) + "\n")
        self.process.stdin.flush()

    def send(self, method, arguments=None):
        self.sequence += 1
        self.process.stdin.write(json.dumps({
            "jsonrpc": "2.0", "id": self.sequence, "method": method, "params": arguments or {},
        }) + "\n")
        self.process.stdin.flush()
        response = self.responses.get(timeout=25)
        if isinstance(response, Exception):
            raise response
        assert response["id"] == self.sequence and "error" not in response, "Unexpected JSON-RPC response"
        return response["result"]

    def call(self, name, arguments=None, error=None):
        result = self.send("tools/call", {"name": name, "arguments": arguments or {}})
        response = json.loads(result["content"][0]["text"])
        assert result["isError"] == (error is not None), (name, response.get("error_code"), response.get("status"))
        if error is not None:
            assert response.get("error_code") == error, (name, error, response.get("error_code"))
        return response

    def run_job(self, tool, arguments, timeout=90):
        job = self.call(tool, arguments)
        assert job["job_state"] == "queued"
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            status = self.call("manage_solutions", {"action": "job_status", "job_id": job["job_id"]})
            if status["job_state"] in {"completed", "partial"}:
                return status["result"]
            assert status["job_state"] in {"queued", "running", "stopping"}, (
                status["job_state"], status.get("result", {}).get("error"),
            )
            time.sleep(0.05)
        raise TimeoutError(f"{tool} job did not finish in {timeout} seconds")
