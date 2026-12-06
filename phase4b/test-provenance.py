"""Bounded synthetic tests for Phase 4C's persisted solution provenance."""

import hashlib
import json
import os
import runpy
import tempfile
from pathlib import Path

from mcp_test_client import McpClient


HERE = Path(__file__).resolve().parent
synthetic = runpy.run_path(str(HERE / "test-synthetic.py"))
BASE, BOARD, CHART, EXE, solve_args = (
    synthetic[key] for key in ("BASE", "BOARD", "CHART", "EXE", "solve_args")
)


def check_metadata(mcp, solution_id, prepared, expected_kind):
    expected_id = prepared["prepared_range_id"]
    inspect = mcp.call("manage_solutions", {"action": "inspect", "solution_id": solution_id})
    provenance = inspect["range_provenance"]
    assert provenance["status"] == "verified"
    assert provenance["prepared_range_id"] == expected_id
    assert provenance["range_set"] == "100bb"
    assert provenance["source_version"] == prepared["range_source"]["version"]
    assert provenance["source_sha256"] == hashlib.sha256(CHART.read_bytes()).hexdigest()
    assert provenance["calculation_method"] == prepared["calculation_method"]
    assert {key: provenance[key] for key in ("oop_position", "ip_position", "oop_path", "ip_path")} == {
        key: BASE[key] for key in ("oop_position", "ip_position", "oop_path", "ip_path")
    }
    assert provenance["override_kind"] == expected_kind
    audit = dict(provenance["override_audit"])
    assert provenance["override_enabled"] is (expected_kind != "normal")
    if provenance["override_enabled"]:
        assert audit.pop("authorization") == "reported_by_client"
    assert audit == prepared["override_audit"]
    assert "resolved_ranges" not in provenance
    query = {"solution_id": solution_id}
    node = {"node_path": [], "combo": "AA"}
    single = mcp.run_job("query_solution", dict(query, **node))
    batch = mcp.run_job("query_solution", dict(query, nodes=[node, node]))
    assert single["range_provenance"] == batch["range_provenance"] == provenance
    assert len(batch["nodes"]) == 2 and all("range_provenance" not in item for item in batch["nodes"])


def check_hit(mcp, args, solved):
    cached = mcp.run_job("solve_spot", args)
    assert cached["cache_hit"] is True and cached["target_reached"] is True
    assert cached["solution_id"] == solved["solution_id"]
    assert cached["input_hash"] == solved["input_hash"]


def main():
    with tempfile.TemporaryDirectory(prefix="phase4c-provenance-") as directory:
        root = Path(directory)
        chart = root / "n8_rc_100bb_v1.0.json"
        chart.write_bytes(CHART.read_bytes())
        appdata = root / "appdata"
        env = dict(os.environ, PERSONAL_SOLVER_RANGES_DIR=str(root), LOCALAPPDATA=str(appdata))
        board = BOARD + ["3s", "4s"]
        override = {"enabled": True, "mode": "replace_final_weight", "reason": "Synthetic no-op", "oop": {"AA": 1}}

        with McpClient(EXE, env) as mcp:
            original = mcp.call("prepare_spot", dict(BASE, board=board))
            noop = mcp.call("prepare_spot", dict(BASE, board=board, range_override=override))
            assert original["statistics"] == noop["statistics"]
            assert original["prepared_range_id"] != noop["prepared_range_id"]
            cases = []
            for prepared, kind in [(original, "normal"), (noop, "no_op_override")]:
                args = solve_args(prepared["prepared_range_id"], board)
                solved = mcp.run_job("solve_spot", args)
                assert solved["target_reached"] is True and solved["cache_hit"] is False
                assert solved["partial"] is False
                check_metadata(mcp, solved["solution_id"], prepared, kind)
                check_hit(mcp, args, solved)
                cases.append((args, solved, prepared, kind))
            assert len({solved["solution_id"] for _, solved, _, _ in cases}) == 2
            assert len({solved["input_hash"] for _, solved, _, _ in cases}) == 2
            first_pid = mcp.process.pid

        cache = appdata / "PersonalSolver"
        with McpClient(EXE, env) as mcp:
            assert mcp.process.pid != first_pid
            for args, solved, prepared, kind in cases:
                check_hit(mcp, args, solved)
                check_metadata(mcp, solved["solution_id"], prepared, kind)

            args, solved, prepared, kind = cases[0]
            chart.write_text(json.dumps(dict(json.loads(CHART.read_bytes()), version="later-synthetic")), encoding="utf-8")
            mcp.call("solve_spot", args, error="RANGE_SOURCE_CHANGED")
            (cache / "prepared-ranges-v1" / (prepared["prepared_range_id"] + ".json")).unlink()
            check_metadata(mcp, solved["solution_id"], prepared, kind)

            manual_args = dict(args, ranges={"oop": "AA", "ip": "JJ"}, range_source="assumed")
            del manual_args["prepared_range_id"]
            manual = mcp.run_job("solve_spot", manual_args)
            view = mcp.call("manage_solutions", {"action": "inspect", "solution_id": manual["solution_id"]})
            assert view["range_provenance"] == {"status": "manual", "range_source": "assumed"}

            solution_input = cache / "cache" / solved["solution_id"] / "input.json"
            good_bytes = solution_input.read_bytes()
            saved_input = json.loads(good_bytes)
            del saved_input["prepared_range_provenance"]
            legacy_bytes = json.dumps(saved_input).encode()
            solution_input.write_bytes(legacy_bytes)
            inspect = {"action": "inspect", "solution_id": solved["solution_id"]}
            response = mcp.send("tools/call", {"name": "manage_solutions", "arguments": inspect})
            assert response["isError"] is True
            assert json.loads(response["content"][0]["text"])["error"].startswith("CACHE_CORRUPTED")
            # A synthetic legacy fixture has valid file checksums but no chart snapshot.
            meta_path = solution_input.with_name("meta.json")
            metadata = json.loads(meta_path.read_bytes())
            metadata["checksums"]["input.json"] = hashlib.sha256(legacy_bytes).hexdigest()
            meta_path.write_text(json.dumps(metadata), encoding="utf-8")
            view = mcp.call("manage_solutions", inspect)
            assert view["range_provenance"] == {"status": "legacy_unavailable", "range_source": "prepared"}

    print("PASS: checksummed provenance, single/batch, legacy/manual, and isolated converged hits after restart")


if __name__ == "__main__":
    main()
