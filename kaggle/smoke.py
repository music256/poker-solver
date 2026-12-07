"""Run one synthetic river solve and query through the Linux CLI."""
import json
import math
import os
from pathlib import Path
import subprocess
import sys
import tempfile

binary = Path(sys.argv[1]).resolve()
fixture_path = Path(__file__).resolve().parents[1] / "phase4d" / "fixtures.json"
fixture = json.loads(fixture_path.read_text())["analytic"]

with tempfile.TemporaryDirectory(prefix="personal-solver-smoke-") as directory:
    request_path = Path(directory) / "request.json"
    env = dict(os.environ, XDG_CACHE_HOME=directory)

    def call(operation, request, **overrides):
        request_path.write_text(json.dumps({"operation": operation, "input": request}))
        result = subprocess.run(
            [binary, "--cli", request_path], env=dict(env, **overrides),
            check=False, capture_output=True, text=True, timeout=30,
        )
        try:
            output = json.loads(result.stdout)
        except json.JSONDecodeError as exc:
            raise RuntimeError(f"No solver JSON: {result.stderr}") from exc
        return result, output

    run, solution = call("solve_spot", fixture["input"])
    assert run.returncode == 0, (solution, run.stderr)
    assert solution["status"] in {"OK", "TARGET_NOT_REACHED"}, solution
    assert solution["build_target"] == "linux-x86_64", solution
    assert solution["iterations"] > 0 and solution["peak_working_set_bytes"] > 0, solution
    run, root = call("query_solution", {
        "solution_id": solution["solution_id"], "node_path": [], "limit": 1,
    })
    assert run.returncode == 0, (root, run.stderr)
    assert root["available_actions"] == ["Check", "AllIn(500)"], root
    equity = root["combos"][0]["equity"]
    from fractions import Fraction
    assert math.isclose(equity, float(Fraction(fixture["expected"]["root_equity"])), abs_tol=1e-6), root
    print(json.dumps({
        "status": solution["status"],
        "target_reached": solution["target_reached"],
        "iterations": solution["iterations"],
        "solve_time_ms": solution["solve_time_ms"],
        "peak_working_set_bytes": solution["peak_working_set_bytes"],
        "root_equity": equity,
    }))
