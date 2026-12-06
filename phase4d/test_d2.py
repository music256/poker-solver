"""Bounded synthetic D2 tests against the production Native executable."""
import argparse
import ctypes
from ctypes import wintypes
import msvcrt
import os
from pathlib import Path
import shutil
import signal
from tempfile import TemporaryDirectory
from time import monotonic, sleep

from d1_common import file_hash, save_json
from d2_runner import ENGINE, MIB, active_pid, cache_state, preflight, process_ended, resources, rpc, session, terminal


def fixture(street="flop", *, compression=False, target=0.000001, iterations=10000, seconds=22):
    # Small, purpose-built D2 ranges and tree; no chart or player data.
    board = ["2h", "6d", "9s", "Kc", "4h"]
    sides = lambda: {"oop": {"bet": ["45%"], "raise": ["a"]}, "ip": {"bet": ["55%"], "raise": ["a"]}}
    return {
        "schema_version": "1.0", "street": street, "board": board[:3 if street == "flop" else 5],
        "starting_pot_bb": 7.2, "effective_stack_bb": 14.5,
        "ranges": {"oop": "AA,AcJc:0.25,KsQs:0.5,8d7d:0.75", "ip": "QQ,AhTh:0.5,7s6s:0.5,JcTc:0.7"},
        "range_source": "benchmark", "rake": {"rate": 0, "cap_bb": 0},
        "tree": dict(flop=sides(), turn=sides(), river=sides(), add_allin_threshold=0,
                     force_allin_threshold=0, merging_threshold=0),
        "settings": {"compression": compression, "target_pct_pot": target,
                     "max_iterations": iterations, "time_limit_s": seconds},
    }


def begin(client, request):
    client.deadline = monotonic() + 4
    result = rpc(client, "solve_spot", request)
    job = result["job_id"]
    client.job_id = job
    return job


def idle(client, local):
    client.deadline = monotonic() + 5
    assert rpc(client, "manage_solutions", {"action": "status"})["status"] == "IDLE"
    path = local / "PersonalSolver" / "cache"
    assert not list(path.glob(".pending-*")) and not list(path.glob(".worker-*"))
    assert not list(path.glob(".*.progress")) and not list(path.glob(".*.stop"))


def error(state, token):
    assert state["job_state"] == "failed", state
    reason = state["result"]["error"]
    assert token in reason, reason
    assert not state["result"].get("solution_id")
    return reason


def fresh(client, request, precision, *, target=True):
    state = terminal(client, begin(client, request), monotonic() + 33)
    assert state["job_state"] in {"completed", "partial"}, state
    summary = state["result"]
    assert summary["engine_commit"] == ENGINE and not summary["cache_hit"], summary
    assert summary["actual_compression"] == precision and summary["requested_compression"] == request["settings"]["compression"]
    assert summary["peak_working_set_bytes"] > 0 and summary["peak_commit_bytes"] > 0
    if target:
        assert summary["target_reached"]
    return summary


def partial_query(client, summary):
    now = monotonic()
    queried = client.job("query_solution", {"solution_id": summary["solution_id"], "node_path": [], "limit": 4},
                         now + 10, now + 13)
    assert queried["job_state"] == "completed" and queried["result"]["partial"] is True
    assert queried["result"]["available_actions"] and queried["result"]["combos"]
    return queried["result"]


def sparse_size(file, size):
    k = ctypes.WinDLL("kernel32", use_last_error=True)
    k.DeviceIoControl.argtypes = (wintypes.HANDLE, wintypes.DWORD, wintypes.LPVOID, wintypes.DWORD,
                                 wintypes.LPVOID, wintypes.DWORD, ctypes.POINTER(wintypes.DWORD), wintypes.LPVOID)
    k.DeviceIoControl.restype = wintypes.BOOL
    k.GetCompressedFileSizeW.argtypes = (wintypes.LPCWSTR, ctypes.POINTER(wintypes.DWORD))
    k.GetCompressedFileSizeW.restype = wintypes.DWORD
    k.SetFilePointerEx.argtypes = (wintypes.HANDLE, ctypes.c_int64, ctypes.c_void_p, wintypes.DWORD)
    k.SetFilePointerEx.restype = wintypes.BOOL
    k.SetEndOfFile.argtypes = (wintypes.HANDLE,)
    k.SetEndOfFile.restype = wintypes.BOOL
    with file.open("xb") as stream:
        handle = msvcrt.get_osfhandle(stream.fileno())
        returned = wintypes.DWORD()
        if not k.DeviceIoControl(handle, 0x000900C4, None, 0, None, 0, ctypes.byref(returned), None):
            raise OSError(ctypes.get_last_error(), "Filesystem did not allow marking test file sparse")
        if not k.SetFilePointerEx(handle, size, None, 0) or not k.SetEndOfFile(handle):
            raise OSError(ctypes.get_last_error(), "Could not set the sparse logical EOF")
    high = wintypes.DWORD()
    low = k.GetCompressedFileSizeW(str(file), ctypes.byref(high))
    allocated = (high.value << 32) | low
    if allocated > MIB:
        raise RuntimeError("Unexpected physical allocation for sparse fixture")
    return allocated


def suite(exe, probe, out):
    out.mkdir(parents=True, exist_ok=False)
    matrix = {}
    results = {"synthetic_inputs": {"flop": fixture(), "river": fixture("river", target=100)},
               "exe_sha256": file_hash(exe), "probe_sha256": file_hash(probe), "resources_initial": resources(out)}

    def check(name, operation):
        try:
            matrix[name] = {"status": "PASS", "evidence": operation()}
        except (AssertionError, EOFError, OSError, RuntimeError, TimeoutError, ValueError, KeyError) as exc:
            matrix[name] = {"status": "FAIL", "error": str(exc) or type(exc).__name__}

    def probe_only():
        path = out / "tree-only"
        path.mkdir()
        assessment = preflight(probe, path, {"operation": "d2_preflight", "input": fixture(), "samples": {"root": []}})
        assert assessment["status"] == "ADMITTED", assessment
        assert assessment["allocated_solver_storage"] is False and assessment["tree_nodes"] > 0
        assert assessment["estimate_32_bit_bytes"] > assessment["estimate_16_bit_bytes"] > 0
        assert assessment["actual_solve_peak_working_set_bytes"] is None
        return assessment

    check("probe_OS_admission_no_solve", probe_only)

    def refusal():
        assessment = matrix["probe_OS_admission_no_solve"]["evidence"]
        cap = assessment["buffer_bytes"] + assessment["additional_float32_storage_bytes"] - 1
        local = out / "refusal-cache"
        with session(exe, local, out / "refusal.rpc.jsonl",
                     overrides={"PERSONAL_SOLVER_ALLOCATION_CAP_BYTES": str(cap)}) as client:
            job = begin(client, fixture())
            refused = terminal(client, job, monotonic() + 33)
            reason = error(refused, "MEMORY_BUDGET_EXCEEDED: before storage allocation")
            assert "16-bit compression" in reason and "estimate_32_bit_bytes=" in reason
            assert not refused.get("progress") and cache_state(client)["solutions"] == []
            idle(client, local)
            # An explicit int16 request may use the same lower ceiling without a silent downgrade.
            request = fixture(compression=True, target=100, iterations=5)
            admitted = fresh(client, request, "int16")
            idle(client, local)
        return {"raw_refusal": refused, "cap_bytes": cap, "explicit_int16": admitted}

    check("refusal_before_storage_no_solution_cleanup_and_explicit_int16", refusal)

    def measurement_and_rollback():
        local = out / "cold-a"
        copy_cache = out / "cold-rollback"
        copied = out / "export"
        with session(exe, local, out / "admission.rpc.jsonl") as client:
            before = cache_state(client)
            assert before["solutions"] == []
            summary = fresh(client, fixture("river", target=100), "float32")
            first = cache_state(client)
            assert len(first["solutions"]) == 1 and 0 < first["storage_bytes"] <= first["quota_bytes"]
            client.deadline = monotonic() + 7
            export = rpc(client, "manage_solutions", {"action": "export", "solution_id": summary["solution_id"],
                                                     "destination": str(copied.resolve()), "confirm": True})
            assert export["status"] == "EXPORTED"
        with session(exe, copy_cache, out / "rollback.rpc.jsonl") as client:
            assert cache_state(client)["solutions"] == []
            dest = copy_cache / "PersonalSolver" / "cache" / summary["solution_id"]
            shutil.copytree(copied, dest)
            client.deadline = monotonic() + 6
            info = rpc(client, "manage_solutions", {"action": "inspect", "solution_id": summary["solution_id"]})
            assert info["solution_id"] == summary["solution_id"]
            with (dest / "input.json").open("ab") as stream:
                stream.write(b" ")
            client.deadline = monotonic() + 6
            corrupt = rpc(client, "manage_solutions", {"action": "inspect", "solution_id": summary["solution_id"]})
            assert "CACHE_CORRUPTED: checksum" in corrupt["error"]
            shutil.copyfile(copied / "input.json", dest / "input.json")
            client.deadline = monotonic() + 6
            restored = rpc(client, "manage_solutions", {"action": "inspect", "solution_id": summary["solution_id"]})
            assert restored["solution_id"] == summary["solution_id"]
            now = monotonic()
            query = client.job("query_solution", {"solution_id": summary["solution_id"], "node_path": []},
                               now + 10, now + 13)
            assert query["job_state"] == "completed" and query["result"]["available_actions"]
        assert file_hash(copied / "input.json") == file_hash(local / "PersonalSolver/cache" / summary["solution_id"] / "input.json")
        return {"cold_before": before, "cache_after": first, "solve": summary, "corrupt_guard": corrupt}

    check("real_OS_guard_peak_measurement_cold_cache_and_rollback", measurement_and_rollback)

    def stop_busy():
        local = out / "stop-cache"
        with session(exe, local, out / "stop.rpc.jsonl") as client:
            job = begin(client, fixture())
            pid = None
            progress = None
            busy = None
            stopped = False

            def request_stop(state):
                nonlocal pid, progress, busy, stopped
                pid = pid or active_pid(local, job, client.process.pid)
                current = state.get("progress")
                if not stopped and pid and current and current["iteration"] > 0:
                    progress = current
                    busy = rpc(client, "solve_spot", fixture("river"))
                    assert "BUSY" in busy["error"] and not busy.get("job_id")
                    command = rpc(client, "manage_solutions", {"action": "job_stop", "job_id": job})
                    assert command["job_state"] == "stopping"
                    stopped = True

            saved = terminal(client, job, monotonic() + 34, request_stop)
            assert progress and pid and process_ended(pid) is True
            assert saved["job_state"] == "partial" and saved["result"]["stop_reason"] == "MANUAL_STOP", saved
            query = partial_query(client, saved["result"])
            idle(client, local)
        return {"progress": progress, "busy": busy, "stop": saved, "partial_query": query, "worker_exit_verified": True}

    check("progress_BUSY_graceful_stop_partial_query", stop_busy)

    def limits_and_crash():
        local = out / "limits-cache"
        with session(exe, local, out / "limits.rpc.jsonl") as client:
            soft = terminal(client, begin(client, fixture(seconds=.001)), monotonic() + 33)
            assert soft["job_state"] == "partial" and soft["result"]["stop_reason"] == "TIME_LIMIT_REACHED", soft
            partial_query(client, soft["result"])
            job = begin(client, fixture())
            worker = None

            def crash(state):
                nonlocal worker
                if worker is None:
                    worker = active_pid(local, job, client.process.pid)
                    if worker is not None:
                        os.kill(worker, signal.SIGTERM)

            failed = terminal(client, job, monotonic() + 33, crash)
            reason = error(failed, "WORKER_CRASH")
            assert worker and process_ended(worker) is True
            idle(client, local)
            recovered = fresh(client, fixture("river", target=100), "float32")
        hard_cache = out / "watchdog-cache"
        with session(exe, hard_cache, out / "watchdog.rpc.jsonl",
                     overrides={"PERSONAL_SOLVER_WATCHDOG_CAP_S": "0.001"}) as client:
            hard = terminal(client, begin(client, fixture()), monotonic() + 12)
            error(hard, "TIME_LIMIT_REACHED: hard watchdog")
            assert not cache_state(client)["solutions"]
            idle(client, hard_cache)
        return {"soft": soft, "crash": reason, "worker_exit_verified": True,
                "recovery": recovered, "hard": hard}

    check("soft_limit_hard_watchdog_worker_crash_and_recovery", limits_and_crash)

    def quota():
        local = out / "quota-cache"
        with session(exe, local, out / "quota.rpc.jsonl") as client:
            before = cache_state(client)
            directory = local / "PersonalSolver" / "cache"
            size = before["quota_bytes"] + 1
            allocated = sparse_size(directory / "d2-synthetic-sparse", size)
            usage = cache_state(client)
            assert usage["storage_bytes"] >= size and usage["solutions"] == []
            failed = terminal(client, begin(client, fixture("river", target=100)), monotonic() + 15)
            error(failed, "CACHE_QUOTA_EXCEEDED")
            assert not cache_state(client)["solutions"]
            idle(client, local)
        return {"logical_size_bytes": size, "allocated_test_file_bytes": allocated, "failure": failed}

    check("sparse_cache_quota_no_published_solution", quota)
    results["matrix"] = matrix
    results["resources_final"] = resources(out)
    results["file_sha256"] = {item.name: file_hash(item) for item in out.iterdir() if item.is_file()}
    save_json(out / "safety-matrix.json", results)
    (out / "safety-matrix.sha256").write_text(file_hash(out / "safety-matrix.json") + "  safety-matrix.json\n",
                                             encoding="ascii")
    for name, row in matrix.items():
        print(f"{row['status']} {name}")
    return matrix


def execute(exe, probe, output):
    if any(row["status"] != "PASS" for row in suite(exe, probe, output).values()):
        raise SystemExit(1)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, required=True)
    parser.add_argument("--probe", type=Path, required=True)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if args.output:
        execute(args.exe.resolve(), args.probe.resolve(), args.output)
    else:
        with TemporaryDirectory(prefix="d2-ci-") as temp:
            execute(args.exe.resolve(), args.probe.resolve(), Path(temp) / "safety")
