"""Phase 4D.2 offline evidence capture. Large solves require explicit execution."""
import argparse
from contextlib import contextmanager
import ctypes
from ctypes import wintypes
import csv
import json
import os
from pathlib import Path
import shutil
import subprocess
from time import monotonic, sleep

from d1_common import HERE, TOOLS, file_hash, hash_json, load_json, save_json
from run_4d_local_validation import ACTIVE, BoundedClient

MIB = 1024 ** 2
ENGINE = "9d1509fe5077d019825f833eed04b16d342dfda1"
COMPLETE = {"completed", "partial"}


class MemoryStatus(ctypes.Structure):
    _fields_ = [("length", wintypes.DWORD), ("load", wintypes.DWORD)] + [
        (name, ctypes.c_uint64) for name in (
            "physical_total_bytes", "physical_available_bytes", "pagefile_total_bytes",
            "pagefile_available_bytes", "virtual_total_bytes", "virtual_available_bytes", "extended_virtual_bytes",
        )
    ]


def resources(path):
    stats = MemoryStatus()
    stats.length = ctypes.sizeof(stats)
    if not ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(stats)):
        raise OSError("GlobalMemoryStatusEx failed")
    usage = shutil.disk_usage(path)
    return {
        "physical_total_bytes": stats.physical_total_bytes,
        "physical_available_bytes": stats.physical_available_bytes,
        "commit_available_bytes": stats.pagefile_available_bytes,
        "commit_limit_bytes": stats.pagefile_total_bytes,
        "commit_scope": "GlobalMemoryStatusEx commit limits as seen by the monitoring process",
        "disk_free_bytes": usage.free,
    }


def env_for(root, cap):
    env = dict(os.environ, LOCALAPPDATA=str(root.resolve()))
    override = env.get("PERSONAL_SOLVER_WATCHDOG_CAP_S")
    if override is not None:
        try:
            existing = float(override)
            if existing >= 0.001:
                cap = min(cap, existing)
        except ValueError:
            pass
    env["PERSONAL_SOLVER_WATCHDOG_CAP_S"] = str(cap)
    return env


def process_ended(pid, timeout_ms=2500):
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.OpenProcess.argtypes = (wintypes.DWORD, wintypes.BOOL, wintypes.DWORD)
    kernel.OpenProcess.restype = wintypes.HANDLE
    kernel.WaitForSingleObject.argtypes = (wintypes.HANDLE, wintypes.DWORD)
    kernel.WaitForSingleObject.restype = wintypes.DWORD
    kernel.CloseHandle.argtypes = (wintypes.HANDLE,)
    handle = kernel.OpenProcess(0x00100000, False, pid)
    if not handle:
        return True if ctypes.get_last_error() == 87 else None
    try:
        return kernel.WaitForSingleObject(handle, timeout_ms) == 0
    finally:
        kernel.CloseHandle(handle)


@contextmanager
def session(exe, cache, journal_path, *, cap=38, overrides=None):
    cache.mkdir(parents=True, exist_ok=True)
    env = env_for(cache, cap)
    if overrides:
        env.update(overrides)
    with journal_path.open("w", encoding="utf-8") as journal:
        with BoundedClient(exe, env, journal, monotonic() + 10) as client:
            tools = client.send("tools/list")["tools"]
            if {tool["name"] for tool in tools} != TOOLS:
                raise ValueError("MCP six-tool contract mismatch")
            yield client


def rpc(client, name, args):
    response = client.send("tools/call", {"name": name, "arguments": args})
    return json.loads(response["content"][0]["text"])


def active_pid(cache, job, server_pid):
    candidate = cache / "PersonalSolver" / "cache" / ".active-job.json"
    try:
        active = load_json(candidate)
    except (OSError, ValueError):
        return None
    if active.get("job_id") == job and job.startswith(f"mcp-{server_pid}-"):
        return active["worker_pid"]
    return None


def terminal(client, job, until, callback=None):
    client.deadline = until
    while monotonic() < until:
        response = rpc(client, "manage_solutions", {"action": "job_status", "job_id": job})
        if response.get("job_state") not in ACTIVE:
            if not response.get("job_state"):
                raise RuntimeError(f"Bad job state: {response}")
            return response
        if callback:
            callback(response)
        sleep(min(0.05, max(0, until - monotonic())))
    raise TimeoutError("D2 solve poll deadline")


def cache_state(client):
    client.deadline = monotonic() + 6
    result = rpc(client, "manage_solutions", {"action": "list"})
    if result.get("status") == "ERROR":
        raise RuntimeError(result["error"])
    return result


def preflight(probe, output, request, limit=45):
    cache = output / "probe-local-app-data"
    cache.mkdir()
    path = output / "preflight-request.json"
    save_json(path, request)
    env = env_for(cache, limit - 8)
    try:
        report = subprocess.run([str(probe), "--preflight", str(path)], env=env,
                                capture_output=True, text=True, timeout=limit, check=False)
        (output / "probe-stderr.log").write_text(report.stderr, encoding="utf-8")
        value = json.loads(report.stdout)
        value["process_exit"] = report.returncode
    except subprocess.TimeoutExpired:
        value = {"status": "BLOCKED", "error": "Preflight subprocess timeout; supervisor terminated"}
    except (ValueError, OSError) as error:
        value = {"status": "FAIL", "error": str(error)}
    value["probe_sha256"] = file_hash(probe)
    value["resources_after_probe"] = resources(output)
    save_json(output / "preflight.json", value)
    return value


def allowed_trace(node, token):
    if node.get("node_type") == "chance":
        street = {"flop": "turn", "turn": "river"}.get(node["street"])
        return token == f"{street}:{token[-2:]}" and token[-2:] in node["possible_cards"]
    return token in node.get("available_actions", [])


def queries(client, solution, samples):
    prefixes = {}
    outcomes = {}
    for name, spec in samples.items():
        path = spec["path"]
        legal = True
        for k in range(len(path) + 1):
            prefix = tuple(path[:k])
            if k and not allowed_trace(prefixes[prefix[:-1]], prefix[-1]):
                outcomes[name] = {"node_path": path, "status": "NOT_SUPPORTED", "invalid_token": prefix[-1],
                                  "parent": prefixes[prefix[:-1]]}
                legal = False
                break
            if prefix not in prefixes:
                start = monotonic()
                found = client.job("query_solution", {"solution_id": solution, "node_path": prefix},
                                   start + 20, start + 23)
                if found["job_state"] != "completed":
                    raise RuntimeError(found)
                prefixes[prefix] = found["result"]
        if legal:
            suffix = {"combo": spec["combo"], "limit": 20} if spec.get("combo") else {}
            if suffix:
                now = monotonic()
                found = client.job("query_solution", {"solution_id": solution, "node_path": path, **suffix},
                                   now + 20, now + 23)
                if found["job_state"] != "completed":
                    raise RuntimeError(found)
                row = found["result"]
            else:
                row = prefixes[tuple(path)]
            expected = set(spec.get("required_actions", []))
            outcomes[name] = {"status": "OK" if expected <= set(row.get("available_actions", [])) else "FAIL",
                              "node": row}
    return outcomes


def solve(exe, output, request, samples, precision, wall, stop_after):
    cache = output / "solve-local-app-data"
    started = monotonic()
    until = started + wall - 10
    result = {"status": "FAIL", "resources_before_solve": resources(output),
              "actual_solve_peak_working_set_bytes": None, "actual_solve_peak_commit_bytes": None}
    progress = []
    pid = None
    try:
        # Lower the inherited watchdog for the child, retaining the Native per-solve guard.
        with session(exe, cache, output / "rpc.jsonl", cap=wall - 11) as client:
            result["cache_before"] = cache_state(client)
            if result["cache_before"]["solutions"]:
                raise RuntimeError("Expected an empty cold cache")
            client.deadline = until
            launch = rpc(client, "solve_spot", request)
            job = launch.get("job_id")
            result["launch"] = launch
            if not job:
                raise RuntimeError(f"Launch failed: {launch}")
            client.job_id = job
            seen = False

            def poll(status):
                nonlocal seen, pid
                pid = pid or active_pid(cache, job, client.process.pid)
                current = status.get("progress")
                if current is not None and (not progress or current != progress[-1]["progress"]):
                    progress.append({"wall_elapsed_s": monotonic() - started, "resources": resources(output),
                                     "progress": current})
                    if (not seen and stop_after is not None and current["iteration"] >= stop_after
                            and status["job_state"] in {"running", "queued"}):
                        result["job_stop"] = rpc(client, "manage_solutions", {"action": "job_stop", "job_id": job})
                        seen = True

            try:
                state = terminal(client, job, until, poll)
            except (TimeoutError, KeyboardInterrupt):
                client.deadline = min(started + wall - 7, monotonic() + 3)
                client.interrupt_job("solve_spot")
                raise
            result["job"] = state
            result["solve_wall_elapsed_s"] = monotonic() - started
            if state["job_state"] not in COMPLETE:
                detail = str(state.get("result", {}).get("error", ""))
                result["status"] = ("BLOCKED" if any(tag in detail for tag in
                                    ("MEMORY_BUDGET_EXCEEDED", "MEMORY_PRESSURE")) else "FAIL")
                return result
            summary = state["result"]
            if (summary.get("engine_commit") != ENGINE or summary.get("cache_hit")
                    or summary.get("actual_compression") != precision
                    or summary.get("requested_compression") is not (precision == "int16")):
                raise ValueError("Unexpected solver identity, cache reuse, or precision")
            result["status"] = "PARTIAL" if summary["partial"] else "COMPLETED"
            result["actual_solve_peak_working_set_bytes"] = summary.get("peak_working_set_bytes")
            result["actual_solve_peak_commit_bytes"] = summary.get("peak_commit_bytes")
            result["queries"] = queries(client, summary["solution_id"], samples)
            result["cache_after"] = cache_state(client)
    except (TimeoutError, KeyboardInterrupt) as error:
        result.update(status="BLOCKED", error=str(error) or type(error).__name__)
    except (AssertionError, EOFError, OSError, RuntimeError, ValueError) as error:
        result.update(status="FAIL", error=str(error))
    finally:
        result["worker_pid"] = pid
        result["worker_exited"] = process_ended(pid) if pid else None
        result["resources_after_run"] = resources(output)
        result["progress"] = progress
        save_json(output / "solve.json", result)
        with (output / "progress.csv").open("w", encoding="utf-8", newline="") as stream:
            columns = ["wall_elapsed_s", "iteration", "exploitability_iteration", "exploitability_chips",
                       "exploitability_bb", "exploitability_pct_pot", "physical_available_bytes"]
            writer = csv.DictWriter(stream, columns, extrasaction="ignore")
            writer.writeheader()
            for row in progress:
                writer.writerow(dict(row["progress"], wall_elapsed_s=row["wall_elapsed_s"],
                                     physical_available_bytes=row["resources"]["physical_available_bytes"]))
    return result


def fixture_input(value):
    if "solve_request" in value:
        return fixture_input(value["solve_request"])
    if value.get("operation") == "solve_spot":
        return value["input"]
    return value


def read_plan(args):
    if not all((args.fixture_file, args.plan, args.chart, args.report)):
        raise ValueError("A heavy fixture requires --fixture-file, --plan, --chart and --report")
    plan = load_json(args.plan)
    if (plan.get("fixture") != args.fixture or plan.get("engine_commit") != ENGINE
            or plan.get("source_chart_match") is not True):
        raise ValueError("Private plan fixture, source chart validation or engine mismatch")
    actual = {label: file_hash(path) for label, path in (
        ("fixture", args.fixture_file), ("chart", args.chart), ("report", args.report))}
    if actual != plan.get("input_file_sha256"):
        raise ValueError("Private fixture, chart or report SHA-256 differs from the audited plan")
    inputs = fixture_input(load_json(args.fixture_file))
    if plan.get("solver_input_sha256") != hash_json(inputs) or not plan.get("samples"):
        raise ValueError("Archived solve input or sample plan differs")
    if args.fixture == "f03.1" and args.precision != "int16":
        raise ValueError("This fixture requires explicit int16")
    if args.fixture == "f01.5" and args.precision == "int16":
        refusal = load_json(args.float32_refusal) if args.float32_refusal else {}
        guard = str(refusal.get("guard_error") or refusal.get("error", ""))
        if (refusal.get("status") != "BLOCKED" or refusal.get("requested_precision") != "float32"
                or refusal.get("plan_sha256") != file_hash(args.plan)
                or not any(tag in guard for tag in ("MEMORY_BUDGET_EXCEEDED", "MEMORY_PRESSURE"))):
            raise ValueError("Provide the matching float32 memory refusal via --float32-refusal")
    return inputs, plan["samples"], actual


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--stage", choices=["D2"], required=True)
    p.add_argument("--fixture", choices=["safety", "f01.5", "f03.1"], required=True)
    for name in ("exe", "probe", "output", "fixture-file", "plan", "chart", "report", "float32-refusal"):
        p.add_argument("--" + name, type=Path, required=name in {"exe", "probe", "output"})
    p.add_argument("--precision", choices=["float32", "int16"])
    p.add_argument("--iterations", type=int, default=30)
    p.add_argument("--time-limit", type=int, default=280)
    p.add_argument("--wall-limit", type=int, default=300)
    p.add_argument("--stop-after", type=int)
    mode = p.add_mutually_exclusive_group()
    mode.add_argument("--preflight", "--dry-run", action="store_true")
    mode.add_argument("--execute", action="store_true")
    a = p.parse_args()
    a.exe = a.exe.resolve(strict=True)
    a.probe = a.probe.resolve(strict=True)
    if a.fixture == "safety":
        if not a.execute:
            p.error("The full safety suite requires --execute; heavy fixtures default to preflight")
        from test_d2 import execute
        execute(a.exe, a.probe, a.output)
        return
    if a.precision is None:
        p.error("Heavy fixtures require explicit --precision")
    if not (1 <= a.iterations <= 30 and 1 <= a.time_limit <= 280
            and a.time_limit + 15 <= a.wall_limit <= 300):
        p.error("D2 ceilings: <=30 iterations, <=280s solver soft limit and <=300s wall including 15s reserve")
    if a.stop_after is not None and not 1 <= a.stop_after < a.iterations:
        p.error("--stop-after must be positive and below --iterations")
    inputs, samples, files = read_plan(a)
    inputs["settings"].update(compression=a.precision == "int16", max_iterations=a.iterations,
                              time_limit_s=a.time_limit)
    a.output.mkdir(parents=True, exist_ok=False)
    result = {"stage": "D2", "fixture": a.fixture, "input_sha256": hash_json(inputs),
              "source_input_file_sha256": files, "exe_sha256": file_hash(a.exe),
              "plan_sha256": file_hash(a.plan), "resources_before_preflight": resources(a.output)}
    try:
        with session(a.exe, a.output / "probe-mcp", a.output / "preflight-rpc.jsonl") as client:
            result["native_tools_list_verified"] = client.process.poll() is None
        assessment = preflight(a.probe, a.output, {"operation": "d2_preflight", "input": inputs,
                               "samples": {name: spec["path"] for name, spec in samples.items()}}, limit=120)
        assessment["requested_precision"] = a.precision
        assessment["plan_sha256"] = result["plan_sha256"]
        guard = str(assessment.get("error", ""))
        if any(tag in guard for tag in ("MEMORY_BUDGET_EXCEEDED", "MEMORY_PRESSURE")):
            assessment["status"] = "BLOCKED"
        save_json(a.output / "preflight.json", assessment)
        result["preflight"] = assessment["status"]
        result["solve_status"] = "NOT_RUN"
        if assessment["status"] == "ADMITTED":
            if assessment.get("engine_commit") != ENGINE:
                raise ValueError("Unexpected tree-probe engine revision")
            nodes = assessment["abstract_nodes"]
            missing = [name for name, sample in samples.items() if nodes.get(name, {}).get("status") != "FOUND"
                       or not set(sample.get("required_actions", [])) <= set(nodes[name].get("actions", []))]
            if missing:
                result["preflight"] = "FAIL"
                result["abstract_path_mismatches"] = missing
            elif a.execute:
                run = solve(a.exe, a.output, inputs, samples, a.precision, a.wall_limit, a.stop_after)
                result["solve_status"] = run["status"]
    finally:
        result["source_input_file_sha256_after"] = {label: file_hash(path) for label, path in (
            ("fixture", a.fixture_file), ("chart", a.chart), ("report", a.report))}
        if result["source_input_file_sha256_after"] != files:
            result["preflight"] = "FAIL"
            result["source_validation_error"] = "Source bytes changed during capture"
        result["output_sha256"] = {f.name: file_hash(f) for f in a.output.iterdir() if f.is_file()}
        save_json(a.output / "manifest.json", result)
        (a.output / "manifest.sha256").write_text(file_hash(a.output / "manifest.json") +
                                                  "  manifest.json\n", encoding="ascii")
    print(f"D2 {a.fixture}: preflight={result['preflight']}; solve={result['solve_status']}")
    if result["preflight"] != "ADMITTED":
        raise SystemExit(2 if result["preflight"] == "BLOCKED" else 1)
    if result["solve_status"] in {"BLOCKED", "FAIL"}:
        raise SystemExit(2 if result["solve_status"] == "BLOCKED" else 1)


if __name__ == "__main__":
    main()
