import copy
import json
import os
from pathlib import Path
import queue
import subprocess
import tempfile
import threading
import time

EXE = Path(os.environ.get("PERSONAL_SOLVER_EXE", "dist/personal-solver.exe")).resolve()
FIXTURE = json.loads(Path(__file__).with_name("flop-small.json").read_text())["input"]


def exercise(process, cache):
    responses = queue.Queue()
    sequence = 0

    def read_responses():
        for line in process.stdout:
            responses.put(json.loads(line))

    threading.Thread(target=read_responses, daemon=True).start()

    def send(method, params=None, notify=False):
        nonlocal sequence
        sequence += 1
        message = {"jsonrpc": "2.0", "method": method, "params": params or {}}
        if not notify:
            message["id"] = sequence
        process.stdin.write(json.dumps(message) + "\n")
        process.stdin.flush()
        if not notify:
            response = responses.get(timeout=15)
            assert response.get("id") == sequence and "error" not in response, response
            return response["result"]

    def call(name, args, error=False):
        result = send("tools/call", {"name": name, "arguments": args})
        payload = json.loads(result["content"][0]["text"])
        if error is not None:
            assert result["isError"] == error, payload
        return payload

    def status(job):
        value = call("manage_solutions", {"action": "job_status", "job_id": job}, error=None)
        assert "job_state" in value, value
        return value

    def wait(job, predicate=lambda value: value["job_state"] in
             {"completed", "partial", "cancelled", "failed"}):
        deadline = time.monotonic() + 60
        while time.monotonic() < deadline:
            value = status(job)
            if predicate(value):
                return value
            time.sleep(0.025)
        raise TimeoutError(job)

    def launch(fixture):
        start = call("solve_spot", fixture)
        assert start["job_id"] and "result" not in start, start
        assert send("ping") == {}
        return start["job_id"]

    def query(solution, **arguments):
        job = call("query_solution", {"solution_id": solution, **arguments})["job_id"]
        result = wait(job)
        assert result["job_state"] == "completed", result
        return result["result"]

    init = send("initialize", {"protocolVersion": "2025-11-25"})
    assert init["serverInfo"]["version"] == "0.3.0"
    send("notifications/initialized", notify=True)
    schema = send("tools/list")["tools"][0]["inputSchema"]
    assert "flop" in schema["properties"]["street"]["enum"]
    for invalid in (["Qc", "8h"], ["Qc", "8h", "Qc"], ["Qc", "8h", "4h", "2s"]):
        call("solve_spot", dict(FIXTURE, board=invalid), error=True)

    for compression in (False, True):
        fixture = copy.deepcopy(FIXTURE)
        fixture["settings"]["compression"] = compression
        state = wait(launch(fixture))
        assert state["job_state"] in {"completed", "partial"}, state
        result = state["result"]
        assert result["compression"] is compression and result["warnings"], result
        assert result["exploitability_iteration"] == result["iterations"]
        assert abs(result["exploitability_bb"] * 100 - result["exploitability_chips"]) < 1e-4
        sid = result["solution_id"]
        turn = ["Check", "Check", "turn:2s"]
        river = turn + ["Check", "Check", "river:3s"]
        requests = [{"node_path": [], "combo": "AA"}, {"node_path": turn, "combo": "AA"},
                    {"node_path": river, "combo": "AA"}]
        batch_result = query(sid, nodes=requests)
        batch = batch_result["nodes"]
        assert [node["street"] for node in batch] == ["flop", "turn", "river"]
        assert all(node["ev_baseline"] == "decision_point_fold_zero" for node in batch)
        assert all(node["combos"] for node in batch)
        for index, request in enumerate(requests):
            single = query(sid, **request)
            assert single.pop("range_provenance", None) == batch_result.get("range_provenance")
            assert batch[index] == single, (request, batch[index])
        assert not query(sid, node_path=[])["combos"]
        print(f"PASS native flop, turn and river traversal, batch equality, compression={compression}")

    fixture = copy.deepcopy(FIXTURE)
    fixture["settings"].update(target_pct_pot=0.000001, max_iterations=100000, time_limit_s=0.001)
    timeout = wait(launch(fixture))
    assert timeout["job_state"] == "partial", timeout
    result = timeout["result"]
    assert result["stop_reason"] == "TIME_LIMIT_REACHED" and not result["target_reached"]
    assert query(result["solution_id"], node_path=[])["partial"]
    second = wait(launch(fixture))
    assert second["result"]["solution_id"] != result["solution_id"]
    print("PASS soft timeout, queryable partial and distinct partial cache identity")

    fixture["settings"].update(time_limit_s=30, max_iterations=1)
    capped = wait(launch(fixture))
    assert capped["job_state"] == "partial", capped
    assert capped["result"]["stop_reason"] == "MAX_ITERATIONS_REACHED"
    assert capped["result"]["iterations"] == capped["result"]["exploitability_iteration"] == 1
    print("PASS iteration cap and final exploitability measurement")

    fixture["settings"]["max_iterations"] = 100000
    job = launch(fixture)
    running = wait(job, lambda state: state["progress"] is not None or state["job_state"] != "running"
                   and state["job_state"] != "queued")
    progress = running["progress"]
    assert running["job_state"] == "running" and progress is not None, running
    assert 0 <= progress["exploitability_iteration"] <= progress["iteration"]
    assert progress["max_iterations"] == 100000
    call("manage_solutions", {"action": "job_stop", "job_id": job})
    stopped = wait(job)
    assert stopped["job_state"] == "partial" and stopped["result"]["stop_reason"] == "MANUAL_STOP", stopped
    assert query(stopped["result"]["solution_id"], node_path=[])["partial"]
    print("PASS real iteration progress and queryable manual stop")

    job = launch(fixture)
    deadline = time.monotonic() + 10
    active_path = cache / ".active-job.json"
    while time.monotonic() < deadline:
        if active_path.exists():
            active = json.loads(active_path.read_text())
            if active["job_id"] == job:
                subprocess.run(["taskkill", "/F", "/PID", str(active["worker_pid"])],
                               capture_output=True, check=True)
                break
        time.sleep(0.025)
    else:
        raise TimeoutError("worker PID was never published")
    failure = wait(job)
    assert failure["job_state"] == "failed" and "WORKER_CRASH" in failure["result"]["error"], failure
    recovered = wait(launch(FIXTURE))
    assert recovered["job_state"] in {"completed", "partial"}, recovered
    print("PASS worker exit, cleanup and recovery")


with tempfile.TemporaryDirectory(prefix="personal-solver-phase4a-") as directory:
    env = dict(os.environ, LOCALAPPDATA=directory)
    with subprocess.Popen([str(EXE), "--mcp"], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, text=True, encoding="utf-8", env=env) as process:
        try:
            exercise(process, Path(directory) / "PersonalSolver" / "cache")
        finally:
            process.stdin.close()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()


def constrained_solve(**bounds):
    with tempfile.TemporaryDirectory(prefix="personal-solver-guard-") as directory:
        request = Path(directory) / "flop.json"
        fixture = copy.deepcopy(FIXTURE)
        fixture["settings"].update(target_pct_pot=0.000001, max_iterations=100000)
        request.write_text(json.dumps({"operation": "solve_spot", "input": fixture}))
        env = dict(os.environ, LOCALAPPDATA=directory, **bounds)
        run = subprocess.run([str(EXE), "--cli", str(request)], env=env,
                             capture_output=True, text=True, timeout=15)
        result = json.loads(run.stdout)
        assert run.returncode != 0 and result["status"] == "ERROR", result
        cache = Path(directory) / "PersonalSolver" / "cache"
        assert not any(path.is_dir() for path in cache.iterdir())
        return result["error"]


reason = constrained_solve(PERSONAL_SOLVER_ALLOCATION_CAP_BYTES=str(32 * 1024**2))
assert all(fragment in reason for fragment in ("before storage allocation", "available_bytes=",
                                                "estimate_32_bit_bytes=", "estimate_16_bit_bytes=",
                                                "buffer_bytes=", "effective_budget_bytes=",
                                                "try 16-bit compression")), reason
print("PASS RAM refusal and compression recommendation under a tightened allocation ceiling")
reason = constrained_solve(PERSONAL_SOLVER_WATCHDOG_CAP_S="0.001")
assert "hard watchdog" in reason, reason
print("PASS hard watchdog terminates the worker without publishing a solution")
