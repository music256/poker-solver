"""Public integration checks. All charts live in a temporary synthetic installation."""

import copy
import json
import math
import os
from pathlib import Path
import shutil
import tempfile

from mcp_test_client import McpClient


HERE = Path(__file__).resolve().parent
EXE = Path(os.getenv("PERSONAL_SOLVER_EXE", "dist/personal-solver.exe")).resolve()
CHART = HERE / "fixtures" / "synthetic-range.json"
BOARD = ["2d", "2h", "Kd"]
STEP = {"spot": "BB synthetic continuation", "action": "r"}
BASE = {
    "range_set": "100bb", "effective_stack_preflop_bb": 115, "effective_stack_postflop_bb": 12,
    "oop_position": "BB", "ip_position": "BTN",
    "oop_path": [{"spot": "BB synthetic opener", "action": "r"}, {"spot": "BB synthetic response", "action": "c"}],
    "ip_path": [{"spot": "BTN synthetic opener", "action": "r"}],
    "board": BOARD, "inspect_combos": {"oop": ["QhKh", "KhQh", "6c5c", "2s2c", "Ac7c"]},
}


def close(actual, expected, tolerance=1e-10):
    assert math.isclose(actual, expected, rel_tol=0, abs_tol=tolerance), (actual, expected)


def request(source, destination, version=None):
    data = json.loads(source.read_bytes())
    if version is not None:
        data["version"] = version
    destination.write_text(json.dumps(data), encoding="utf-8")
    return data


def solve_args(prepared_id, board):
    fixture = json.loads((HERE.parent / "phase4a" / "flop-small.json").read_bytes())["input"]
    del fixture["ranges"], fixture["range_source"]
    fixture.update(street="river", board=board, prepared_range_id=prepared_id)
    fixture["settings"].update(target_pct_pot=100, max_iterations=10)
    return fixture


def check_schema(mcp, chart, original):
    def invalid(data):
        source = data if isinstance(data, str) else json.dumps(data)
        chart.write_text(source, encoding="utf-8")
        mcp.call("list_ranges", {"range_set": "100bb"}, error="RANGE_SCHEMA_INVALID")

    invalid("{")
    invalid('{"meta":{"duplicate":1,"dupli\\u0063ate":2},' + original.decode().lstrip()[1:])
    invalid(original.decode().replace('"r": 50', '"r": 25, "r": 50', 1))
    for field in ("version", "date", "source", "meta", "legend", "spots"):
        changed = json.loads(original)
        del changed[field]
        invalid(changed)
    for key, record in [
        ("AK", {"r": 100}), ("KAo", {"r": 100}), ("AAs", {"r": 100}),
        ("AKs", {"x": 100}), ("AKs", {"r": "100"}), ("AKs", {"r": True}),
        ("AKs", {"r": -1, "f": 101}), ("AKs", {"r": 101}), ("AKs", {"r": 99}),
        ("AKs", []),
    ]:
        changed = json.loads(original)
        changed["spots"]["BB synthetic opener"][key] = record
        invalid(changed)
    for spots in ({}, {"BB invalid": {}}, []):
        changed = json.loads(original)
        changed["spots"] = spots
        invalid(changed)
    changed = json.loads(original)
    changed["codename"] = "Optional test metadata"
    chart.write_text(json.dumps(changed), encoding="utf-8")
    assert mcp.call("list_ranges", {"range_set": "100bb"})["range_sets"][0]["validation"] == "valid"
    chart.write_bytes(original)


def check_preparation(mcp):
    tools = {item["name"]: item["inputSchema"] for item in mcp.send("tools/list")["tools"]}
    assert {"list_ranges", "prepare_spot", "solve_spot", "query_solution", "manage_solutions"} <= set(tools)
    assert "prepared_range_id" in tools["solve_spot"]["properties"]
    all_sets = mcp.call("list_ranges")["range_sets"]
    assert {item["range_set"] for item in all_sets} == {"100bb", "200bb"}
    assert all("spot_names" not in item and "resolved_ranges" not in item for item in all_sets)
    assert all(item["spot_count"] == 6 and item["validation"] == "valid" for item in all_sets)
    found = mcp.call("list_ranges", {"range_set": "100bb", "search": "bb SYNTHETIC"})["range_sets"][0]
    assert found["matched_spots"] == 5
    assert all(spot.startswith("BB") for spot in found["spot_names"])
    result = mcp.call("prepare_spot", BASE)
    assert len(result["prepared_range_id"]) == 64
    assert result["override_audit"] == {"enabled": False}
    assert result["statistics"]["oop"]["hand_classes"] == 4
    assert result["statistics"]["oop"]["physical_combos_before"] == 20
    assert result["statistics"]["oop"]["physical_combos_after"] == 14
    for field, expected in (
        ("weighted_combos_before", 12.8008),
        ("weighted_combos_after", 7.6008),
    ):
        actual = result["statistics"]["oop"][field]
        close(actual, expected)
        close(actual + 2e-7, expected, tolerance=1e-6)
        drifted = actual + 2e-6
        assert math.isclose(drifted, expected, abs_tol=0.005)
        assert not math.isclose(drifted, expected, rel_tol=0, abs_tol=1e-6), field
    close(result["statistics"]["ip"]["weighted_combos_after"], 9.0)
    assert {item["code"] for item in result["warnings"]} == {"STACK_DEPTH_APPROXIMATION", "COMBO_NOT_IN_RANGE"}
    observed = {item["combo"]: item["weight"] for item in result["inspected_combos"]["oop"]}
    assert len(result["inspected_combos"]["oop"]) == len(observed) == 4
    close(observed["KhQh"], 0.2)
    close(observed["6c5c"], 0.0002)
    close(observed["2s2c"], 1)
    close(observed["Ac7c"], 0)

    reverse = mcp.call("prepare_spot", dict(BASE, board=BOARD[::-1], inspect_combos={}))
    assert reverse["prepared_range_id"] == result["prepared_range_id"]
    multi = dict(BASE, oop_path=BASE["oop_path"] + [STEP])
    more = mcp.call("prepare_spot", multi)
    close(more["inspected_combos"]["oop"][0]["weight"], 0.05)
    assert more["prepared_range_id"] != result["prepared_range_id"]
    first_only = mcp.call("prepare_spot", dict(BASE, oop_path=BASE["oop_path"][:1]))
    missing_fold = mcp.call("prepare_spot", dict(BASE, oop_path=BASE["oop_path"][:1] + [
        {"spot": "BB synthetic all fold", "action": "f"},
    ]))
    assert first_only["statistics"] == missing_fold["statistics"]
    bad = mcp.call("prepare_spot", dict(BASE, oop_path=[{"spot": "BB synthetic missing", "action": "r"}]),
                   error="SPOT_NOT_FOUND")
    assert bad["range_set"] == "100bb" and bad["requested_spot"] == "BB synthetic missing"
    assert bad["suggestions"] and set(bad["suggestions"]) <= set(found["spot_names"])
    assert bad["auto_substitution"] is False
    mcp.call("prepare_spot", dict(BASE, oop_position="SB"), error="INVALID_ACTION_PATH")
    mcp.call("prepare_spot", dict(BASE, oop_path=[STEP, STEP]), error="INVALID_ACTION_PATH")
    mcp.call("prepare_spot", dict(BASE, oop_path=[dict(STEP, action="5bet")]), error="INVALID_ACTION_PATH")
    for action, hand in [("r", "KQs"), ("j", "AA")]:
        chosen = mcp.call("prepare_spot", dict(BASE, oop_path=[{"spot": "BB synthetic jam", "action": action}]))
        assert chosen["statistics"]["oop"]["hand_classes"] == 1
        assert chosen["statistics"]["oop"]["physical_combos_before"] == {"KQs": 4, "AA": 6}[hand]
    mcp.call("prepare_spot", dict(BASE, oop_path=[dict(STEP, action="c")]), error="EMPTY_FINAL_RANGE")
    for board in (["2c", "2c", "3d"], ["2d", "Kh", "Wx"], ["2d", "Kh"]):
        mcp.call("prepare_spot", dict(BASE, board=board), error="INVALID_BOARD")
    for combo in ("AhAh", "AkJs", "2h2c"):
        mcp.call("prepare_spot", dict(BASE, inspect_combos={"oop": [combo]}), error="INVALID_COMBO")

    override = {"enabled": True, "mode": "replace_final_weight", "reason": "Synthetic test", "oop": {"A7s": .25, "AA": 0}}
    changed = mcp.call("prepare_spot", dict(BASE, range_override=override))
    assert changed["override_audit"]["oop"]["hand_weights"] == {
        "A7s": {"before": 0, "after": 0.25}, "AA": {"before": 1, "after": 0},
    }
    assert changed["warnings"][-1]["code"] == "RANGE_OVERRIDE_ACTIVE"
    assert changed["inspected_combos"]["oop"][-1]["weight"] == 0.25
    close(changed["statistics"]["oop"]["weighted_combos_after"], 2.6008)
    reorder = copy.deepcopy(override)
    reorder["oop"] = {"AA": 0, "A7s": .25}
    assert mcp.call("prepare_spot", dict(BASE, range_override=reorder))["prepared_range_id"] == changed["prepared_range_id"]
    mcp.call("prepare_spot", dict(BASE, range_override=dict(override, oop={"A7s": 1.2})), error="INVALID_OVERRIDE")
    mcp.call("prepare_spot", dict(BASE, range_override=dict(override, oop={"AK": 1})), error="INVALID_OVERRIDE")
    mcp.call("prepare_spot", dict(BASE, range_override=dict(override, reason=" ")), error="INVALID_OVERRIDE")
    mcp.call("prepare_spot", dict(BASE, range_override=dict(override, enabled=False)), error="INVALID_OVERRIDE")
    mcp.call("prepare_spot", dict(BASE, board=["2d", "2h", "2s"], inspect_combos={},
                                         range_override=dict(override, oop={"22": .1})), error="INVALID_OVERRIDE")

    river = BOARD + ["3s", "4s"]
    standard = mcp.call("prepare_spot", dict(BASE, board=river))
    noop = mcp.call("prepare_spot", dict(BASE, board=river, range_override=dict(override, oop={"AA": 1})))
    swapped = mcp.call("prepare_spot", dict(BASE, board=BOARD + river[3:][::-1]))
    assert standard["statistics"] == noop["statistics"] == swapped["statistics"]
    assert len({x["prepared_range_id"] for x in (standard, noop, swapped)}) == 3
    return river, standard, noop


def check_solver(mcp, river, standard, noop):
    prepared_id = standard["prepared_range_id"]
    args = solve_args(prepared_id, river)
    mcp.call("solve_spot", dict(args, board=BOARD + river[3:][::-1]), error="INVALID_BOARD")
    mcp.call("solve_spot", dict(args, ranges={"oop": "AA"}), error="INVALID_INPUT")
    mcp.call("solve_spot", dict(args, effective_stack_bb=13), error="INVALID_INPUT")
    mcp.call("solve_spot", dict(args, prepared_range_provenance={"prepared_range_id": prepared_id}), error="INVALID_INPUT")
    solved = mcp.run_job("solve_spot", args)
    assert solved["prepared_range_id"] == prepared_id
    assert solved["target_reached"]
    reordered = mcp.run_job("solve_spot", dict(args, board=BOARD[::-1] + river[3:]))
    assert reordered["cache_hit"] and reordered["solution_id"] == solved["solution_id"]
    query = mcp.run_job("query_solution", {"solution_id": solved["solution_id"], "node_path": [], "combo": "65s"})
    assert query["node_type"] == "decision" and query["combos"]
    for row in query["combos"]:
        close(row["weight"], 0.0002, 1e-7)
    overridden = mcp.run_job("solve_spot", dict(args, prepared_range_id=noop["prepared_range_id"]))
    assert overridden["solution_id"] != solved["solution_id"] and not overridden["cache_hit"]
    manual = dict(args, ranges={"oop": "AA,22,KQs:0.2,65s:0.0002", "ip": "JJ,T9o:0.25"}, range_source="manual")
    del manual["prepared_range_id"]
    manual_result = mcp.run_job("solve_spot", manual)
    assert manual_result["solution_id"] not in {solved["solution_id"], overridden["solution_id"]}
    return solved


def main():
    with tempfile.TemporaryDirectory(prefix="phase4b-synthetic-") as work:
        root = Path(work)
        ranges = root / "charts"
        ranges.mkdir()
        original = CHART.read_bytes()
        chart = ranges / "n8_rc_100bb_v1.0.json"
        chart.write_bytes(original)
        (ranges / "n8_rc_200bb_v1.1.json").write_bytes(original)
        environment = dict(os.environ, LOCALAPPDATA=str(root / "appdata"), PERSONAL_SOLVER_RANGES_DIR=str(ranges))
        installed = root / "installed"
        shutil.copytree(ranges, installed / "ranges")
        fallback_exe = installed / EXE.name
        shutil.copyfile(EXE, fallback_exe)
        fallback_env = dict(environment)
        del fallback_env["PERSONAL_SOLVER_RANGES_DIR"]
        with McpClient(fallback_exe, fallback_env, cwd=root) as mcp:
            assert mcp.call("list_ranges")["status"] == "OK"
        with McpClient(fallback_exe, dict(environment, PERSONAL_SOLVER_RANGES_DIR=str(root / "missing"))) as mcp:
            mcp.call("list_ranges", error="RANGE_DIRECTORY_NOT_FOUND")
            manual = solve_args("unused", BOARD + ["3s", "4s"])
            del manual["prepared_range_id"]
            manual.update(ranges={"oop": "AA", "ip": "JJ"}, range_source="manual")
            assert mcp.run_job("solve_spot", manual)["target_reached"]
        with McpClient(EXE, environment, cwd=root) as mcp:
            check_schema(mcp, chart, original)
            river, standard, noop = check_preparation(mcp)
        with McpClient(EXE, environment, cwd=root) as mcp:
            solved = check_solver(mcp, river, standard, noop)
            args = solve_args(standard["prepared_range_id"], river)
            reordered = json.dumps(json.loads(original), sort_keys=True).encode()
            chart.write_bytes(reordered)
            current = mcp.call("list_ranges", {"range_set": "100bb"})["range_sets"][0]
            assert current["semantic_sha256"] == standard["range_source"]["semantic_sha256"]
            assert current["sha256"] != standard["range_source"]["sha256"]
            mcp.call("solve_spot", args, error="RANGE_SOURCE_CHANGED")
            chart.write_bytes(original)
            config = ranges / "range-config.json"
            mapping = {"schema_version": "1.0", "range_sets": {"100bb": {"nominal_stack_bb": 100, "file": "../outside.json"}}}
            config.write_text(json.dumps(mapping), encoding="utf-8")
            mcp.call("list_ranges", error="RANGE_CONFIG_INVALID")
            mapping["range_sets"]["100bb"]["file"] = "versioned.json"
            config.write_text(json.dumps(mapping), encoding="utf-8")
            mcp.call("list_ranges", {"range_set": "100bb"}, error="RANGE_SET_NOT_FOUND")
            replacement = ranges / "versioned.json"
            request(CHART, replacement, "synthetic-test-2")
            mcp.call("solve_spot", args, error="RANGE_SOURCE_CHANGED")
            rebased = mcp.call("prepare_spot", dict(BASE, board=river))
            assert rebased["range_source"]["version"] == "synthetic-test-2"
            assert rebased["prepared_range_id"] != standard["prepared_range_id"]
            new_solve = mcp.run_job("solve_spot", dict(args, prepared_range_id=rebased["prepared_range_id"]))
            assert new_solve["solution_id"] != solved["solution_id"] and not new_solve["cache_hit"]
            config.unlink()
            chart.unlink()
            mcp.call("solve_spot", args, error="RANGE_SOURCE_CHANGED")
            chart.write_bytes(original)
            prepared_file = Path(environment["LOCALAPPDATA"]) / "PersonalSolver" / "prepared-ranges-v1" / (standard["prepared_range_id"] + ".json")
            original_metadata = prepared_file.read_bytes()
            document = json.loads(original_metadata)
            document["metadata"]["schema_version"] = "999"
            prepared_file.write_text(json.dumps(document), encoding="utf-8")
            mcp.call("solve_spot", args, error="PREPARED_RANGE_CORRUPT")
            prepared_file.unlink()
            mcp.call("solve_spot", args, error="PREPARED_RANGE_NOT_FOUND")
            assert mcp.call("prepare_spot", dict(BASE, board=river))["prepared_range_id"] == standard["prepared_range_id"]
    print("PASS: Phase 4B synthetic schema, conditional ranges, blockers, overrides, MCP/cache, solver and query")


if __name__ == "__main__":
    main()
