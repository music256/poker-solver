"""Offline D1 synthetic validation through Windows STDIO MCP."""
import argparse
import copy
import csv
import json
import math
import os
from pathlib import Path
import platform
from queue import Empty
import subprocess
import sys
from time import monotonic, sleep

from d1_common import HERE, TOOLS, file_hash, hash_json, load_json, lock, save_json

# In the repository use the previously audited transport. The offline kit puts it alongside this script.
if not (HERE / "mcp_test_client.py").is_file():
    sys.path.insert(0, str(HERE.parent / "phase4b"))
from mcp_test_client import McpClient

ACTIVE = {"queued", "running", "stopping"}


class BoundedClient(McpClient):
    def __init__(self, exe, env, journal, deadline):
        self.deadline = deadline
        self.journal = journal
        self.job_id = None
        super().__init__(exe, env)

    def send(self, method, arguments=None):
        if monotonic() >= self.deadline:
            raise TimeoutError(f"Deadline before {method}")
        self.sequence += 1
        request = {"jsonrpc": "2.0", "id": self.sequence, "method": method, "params": arguments or {}}
        self.record("request", request)
        self.process.stdin.write(json.dumps(request) + "\n")
        self.process.stdin.flush()
        while (remaining := self.deadline - monotonic()) > 0:
            try:
                response = self.responses.get(timeout=remaining)
            except Empty:
                break
            if isinstance(response, Exception):
                raise response
            self.record("response", response)
            if response.get("id") == self.sequence:
                if "error" in response:
                    raise RuntimeError(response["error"])
                return response["result"]
            if not isinstance(response.get("id"), int) or response["id"] > self.sequence:
                raise RuntimeError("Unexpected RPC response ID")
        raise TimeoutError(f"Deadline awaiting {method}")

    def record(self, direction, data):
        self.journal.write(json.dumps({"direction": direction, "data": data}) + "\n")
        self.journal.flush()

    def __exit__(self, *_):
        if self.process.stdin and not self.process.stdin.closed:
            try:
                self.process.stdin.close()
            except OSError:
                pass
        forced = False
        try:
            self.process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            forced = True
            self.process.kill()
            self.process.wait(timeout=2)
        finally:
            self.record("transport_exit", {"forced": forced, "returncode": self.process.poll()})
            self.process.stdout.close()

    def job(self, name, args, deadline, cleanup_until):
        self.deadline = deadline
        self.job_id = self.call(name, args)["job_id"]
        try:
            while True:
                state = self.call("manage_solutions", {"action": "job_status", "job_id": self.job_id})
                if state["job_state"] not in ACTIVE:
                    return state
                sleep(min(0.05, max(0, deadline - monotonic())))
        except (TimeoutError, KeyboardInterrupt):
            self.deadline = min(cleanup_until, monotonic() + 4)
            self.interrupt_job(name)
            raise
        finally:
            self.job_id = None

    def interrupt_job(self, name):
        try:
            if name == "solve_spot":
                self.call("manage_solutions", {"action": "job_stop", "job_id": self.job_id})
            state = self.call("manage_solutions", {"action": "job_status", "job_id": self.job_id})
            if state["job_state"] in ACTIVE:
                self.call("manage_solutions", {"action": "job_cancel", "job_id": self.job_id})
            while state["job_state"] in ACTIVE and monotonic() < self.deadline:
                state = self.call("manage_solutions", {"action": "job_status", "job_id": self.job_id})
                sleep(0.05)
            self.record("interrupt_status", state)
        except (AssertionError, EOFError, OSError, RuntimeError, TimeoutError) as error:
            self.record("interrupt_error", str(error))


def checked_result(state):
    if state["job_state"] not in {"completed", "partial"}:
        raise RuntimeError(f"Job ended in {state['job_state']}: {state.get('result')}")
    return state["result"]


def collect_nodes(client, solution_id, samples):
    # Capture every prefix too. This proves each token legal and supplies action-conditioned
    # opponent support at downstream nodes.
    paths = sorted({tuple(path[:i]) for path in samples.values() for i in range(len(path) + 1)},
                   key=lambda path: (len(path), path))
    by_path = {}
    for start in range(0, len(paths), 8):
        batch = paths[start:start + 8]
        now = monotonic()
        output = checked_result(client.job("query_solution", {
            "solution_id": solution_id,
            "nodes": [{"node_path": path, "limit": 32} for path in batch],
        }, now + 20, now + 24))
        for path, node in zip(batch, output["nodes"], strict=True):
            if tuple(node["node_path"]) != path:
                raise ValueError("Query returned a different path")
            if node["node_type"] == "decision" and node["total_combos"] != len(node["combos"]):
                now = monotonic()
                node = checked_result(client.job("query_solution", {
                    "solution_id": solution_id, "node_path": path, "limit": 200,
                }, now + 20, now + 24))
                if tuple(node["node_path"]) != path or len(node["combos"]) != node["total_combos"]:
                    raise ValueError("Fixture exceeds the query row limit")
            by_path[path] = node
    for path in paths:
        if not path:
            continue
        parent = by_path[path[:-1]]
        token = path[-1]
        if parent["node_type"] == "decision":
            legal = token in parent["available_actions"]
        elif parent["node_type"] == "chance":
            next_street = {"flop": "turn", "turn": "river"}[parent["street"]]
            legal = token == f"{next_street}:{token[-2:]}" and token[-2:] in parent["possible_cards"]
        else:
            legal = False
        if not legal:
            raise ValueError(f"Illegal reported transition: {path}")
    return by_path


def add_support(by_path, root_ranges):
    from d1_common import holding
    support = {}
    initial = {side: {combo: float(w) for combo, w in values.items()} for side, values in root_ranges.items()}
    for path, node in by_path.items():
        weights = copy.deepcopy(initial if not path else support[path[:-1]])
        if path:
            source = by_path[path[:-1]]
            if source["node_type"] == "decision":
                action = source["available_actions"].index(path[-1])
                weights[source["current_player"]] = {
                    "".join(holding(row["combo"])): row["weight"] * row["action_frequencies"][action]
                    for row in source["combos"] if row["action_frequencies"][action] is not None
                }
        board = set(node["current_board"])
        weights = {side: {combo: w for combo, w in rows.items() if w > 0 and not board.intersection(holding(combo))}
                   for side, rows in weights.items()}
        support[path] = weights
        if node["node_type"] != "decision":
            continue
        side = node["current_player"]
        opponent = "ip" if side == "oop" else "oop"
        node["opponent_support"] = weights[opponent]
        node["opponent_support_kind"] = "root_weights_propagated_using_reported_action_frequencies"
        node["reach_status"] = "unavailable"
        for row in node["combos"]:
            if row["normalized_weight"] > 0:
                if not math.isclose(sum(row["action_frequencies"]), 1, abs_tol=1e-5, rel_tol=0):
                    raise ValueError("Non-normalized strategy at a reachable combo")
        current = [row for row in node["combos"] if row["normalized_weight"] > 0]
        denominator = sum(row["normalized_weight"] for row in current)
        node["range_equity"] = (sum(row["equity"] * row["normalized_weight"] for row in current) / denominator
                                if denominator else None)


def write_csv(path, nodes):
    fields = ["sample", "path_json", "player", "combo", "action", "weight", "normalized_weight",
              "equity", "range_ev_bb", "action_ev_bb", "frequency", "ev_loss_bb", "reach"]
    with path.open("w", encoding="utf-8", newline="") as stream:
        writer = csv.writer(stream)
        writer.writerow(fields)
        for label, node in nodes.items():
            for row in node.get("combos", []):
                for idx, action in enumerate(node["available_actions"]):
                    writer.writerow([label, json.dumps(node["node_path"]), node["current_player"], row["combo"], action,
                                     row["weight"], row["normalized_weight"], row["equity"], node["range_ev_bb"],
                                     row["action_ev_bb"][idx], row["action_frequencies"][idx],
                                     row["ev_loss_bb"][idx], row.get("reach")])


def run(exe, book, case, label, output, dry=False, bounded=False):
    exe = exe.resolve(strict=True)
    if bounded and (label == "medium" or case["input"]["settings"]["time_limit_s"] > 30):
        raise ValueError("The bounded suite supports only small fixtures with internal time <=30s")
    canonical = lock(book, case)
    # No shared cache or fallback to an existing installation.
    output.mkdir(parents=True, exist_ok=False)
    (output / "local-app-data").mkdir()
    env = dict(os.environ, LOCALAPPDATA=str((output / "local-app-data").resolve()))
    env.pop("PERSONAL_SOLVER_RANGES_DIR", None)
    if bounded:
        try:
            existing_cap = float(env.get("PERSONAL_SOLVER_WATCHDOG_CAP_S", "39"))
        except ValueError:
            existing_cap = 39
        env["PERSONAL_SOLVER_WATCHDOG_CAP_S"] = str(min(39, existing_cap) if existing_cap >= 0.001 else 39)
    result = {
        "schema": "d1-evidence-v1", "fixture": label, "implementation": "native",
        "host": platform.platform(), "executable_sha256": file_hash(exe),
        "input_sha256": hash_json(case["input"]), "identity": canonical, "identity_sha256": hash_json(canonical),
        "units": {"pot_stack_actions": "integer_chips_after_normalization", "ev": "bb", "equity_frequency": "fraction"},
    }
    save_json(output / "input.json", case["input"])
    start = monotonic()
    try:
        with (output / "rpc.jsonl").open("w", encoding="utf-8") as journal:
            with BoundedClient(exe, env, journal, start + 8) as client:
                client.deadline = start + 12
                result["tools"] = sorted(tool["name"] for tool in client.send("tools/list")["tools"])
                if set(result["tools"]) != TOOLS:
                    raise ValueError("MCP tools/list differs from the six-tool contract")
                result["status"] = "NOT RUN"
                if not dry:
                    now = monotonic()
                    wait = case["input"]["settings"]["time_limit_s"] + 10
                    deadline = min(start + 45, now + wait) if bounded else now + wait
                    state = client.job("solve_spot", case["input"], deadline, deadline + 4)
                    result["runtime_s"] = monotonic() - start
                    summary = checked_result(state)
                    if summary["engine_commit"] != canonical["engine_revision"] or summary["cache_hit"]:
                        raise ValueError("Engine revision differs or the solve was not fresh")
                    result["solve"] = summary
                    result["status"] = "PARTIAL" if summary["partial"] else "COMPLETE"
                    result["fixed_iterations"] = (
                        summary["iterations"] == canonical["requested_iterations"]
                        and summary["stop_reason"] == "MAX_ITERATIONS_REACHED"
                        and summary["actual_compression"] == canonical["precision"]
                    )
                    nodes = collect_nodes(client, summary["solution_id"], case["samples"])
                    add_support(nodes, canonical["ranges"])
                    result["nodes"] = {label: nodes[tuple(path)] for label, path in case["samples"].items()}
                    result["query_prefixes"] = list(nodes.values())
                    write_csv(output / "nodes.csv", result["nodes"])
    except (AssertionError, EOFError, OSError, RuntimeError, TimeoutError, ValueError, KeyboardInterrupt) as error:
        result["status"] = "BLOCKED" if isinstance(error, (TimeoutError, KeyboardInterrupt)) else "FAIL"
        result["error"] = str(error) or type(error).__name__
        raise
    finally:
        result["output_hashes"] = {file.name: file_hash(file) for file in output.iterdir() if file.is_file()}
        save_json(output / "evidence.json", result)
        (output / "evidence.sha256").write_text(file_hash(output / "evidence.json") + "  evidence.json\n", encoding="ascii")
    return result


def main():
    stage = argparse.ArgumentParser(add_help=False)
    stage.add_argument("--stage", choices=["D1", "D2"])
    if stage.parse_known_args()[0].stage == "D2":
        from d2_runner import main as d2_main
        return d2_main()
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--stage", required=True, choices=["D1"])
    p.add_argument("--fixture", required=True, choices=["analytic", "small-flop", "small-turn", "small-river", "medium"])
    p.add_argument("--exe", required=True, type=Path)
    p.add_argument("--output", required=True, type=Path)
    p.add_argument("--dry-run", "--preflight", action="store_true")
    p.add_argument("--bounded", action="store_true", help="Apply the agent/CI wall-clock cap")
    p.add_argument("--precision", choices=["float32", "int16"])
    p.add_argument("--iterations", type=int)
    p.add_argument("--time-limit", type=float)
    args = p.parse_args()
    book = load_json(HERE / "fixtures.json")
    case = book["analytic"] if args.fixture == "analytic" else book["fixtures"][args.fixture]
    settings = case["input"]["settings"]
    if args.precision:
        settings["compression"] = args.precision == "int16"
    if args.iterations is not None:
        if not 1 <= args.iterations <= 100000:
            p.error("--iterations must be between 1 and 100000")
        settings["max_iterations"] = args.iterations
    if args.time_limit is not None:
        if not 0.001 <= args.time_limit <= 3600:
            p.error("--time-limit must be between .001 and 3600 seconds")
        settings["time_limit_s"] = args.time_limit
    try:
        result = run(args.exe, book, case, args.fixture, args.output, args.dry_run, args.bounded)
    except (AssertionError, EOFError, OSError, RuntimeError, TimeoutError, ValueError, KeyboardInterrupt) as error:
        p.exit(2, f"D1 capture failed: {error}\n")
    print(f"{args.fixture}: {result['status']}")
    if "solve" in result:
        print(f"{result['solve']['iterations']} iterations; {result['solve']['stop_reason']}; "
              f"fixed count met: {result['fixed_iterations']}")


if __name__ == "__main__":
    main()
