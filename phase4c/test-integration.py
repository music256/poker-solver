"""Synthetic chart mapping, prepare_spot and bounded solve/query end to end."""
import copy
import hashlib
import json
import os
from pathlib import Path
from tempfile import TemporaryDirectory

import runpy

support = runpy.run_path(str(Path(__file__).with_name("test-parser.py")))
BASE, EXE, McpClient, parse, reasons = (support[name] for name in ("BASE", "EXE", "McpClient", "parse", "reasons"))

CHART = {
    "version": "mock-line-v1", "date": "2026-01-01", "source": "Synthetic CI fixture",
    "meta": {}, "legend": {},
    "spots": {
        "BTN open": {"AA": {"r": 90, "f": 10}},
        "BB vs BTN open": {"JJ": {"r": 30, "c": 60, "f": 10}},
        "BTN open vs BB 3-bet": {"AA": {"r": 40, "c": 40, "f": 20}},
        "BB 3-bet vs BTN 4-bet": {"JJ": {"c": 25, "f": 75}},
        "UTG open": {"JJ": {"r": 80, "f": 20}},
        "BTN vs UTG open": {"AA": {"c": 90, "f": 10}},
    },
}


def check_down(preflop, amount):
    return preflop + f"""*** FLOP *** [3d Jc 5h]
bb11: checks
Hero: checks
*** TURN *** [3d Jc 5h] [7s]
bb11: checks
Hero: checks
*** RIVER *** [3d Jc 5h 7s] [Td]
bb11: checks
Hero: checks
Hero collected {amount} from pot
*** SUMMARY ***
Total pot {amount} | Rake $0
"""


def check_lines(mcp, chart):
    result = parse(mcp, BASE, range_set="100bb")
    assert result["status"] == "OK" and result["ready_to_prepare"]
    assert result["preflop_line"]["pot_type"] == "SRP"
    assert not result["blocking_reasons"]
    warnings = {entry["code"] for entry in result["warnings"]}
    assert {"STACK_DEPTH_APPROXIMATION", "PREFLOP_SIZING_APPROXIMATION", "SIZING_HINT_ONLY"} <= warnings
    args = result["prepare_spot_input"]
    assert args["board"] == ["3d", "Jc", "5h"]
    assert args["oop_path"] == [{"spot":"BB vs BTN open","action":"c"}]
    assert args["ip_path"] == [{"spot":"BTN open","action":"r"}]
    assert args["inspect_combos"] == {"oop": [], "ip": ["AhKc"]}
    assert args["expected_source_sha256"] == hashlib.sha256(chart.read_bytes()).hexdigest()
    prepared = mcp.call("prepare_spot", args)
    assert result["selected_chart"]["source_sha256"] == prepared["range_source"]["sha256"]
    assert prepared["inspected_combos"]["ip"][0]["weight"] == 0
    assert "COMBO_NOT_IN_RANGE" in {warning["code"] for warning in prepared["warnings"]}
    assert abs(prepared["statistics"]["oop"]["weighted_combos_after"] - 3 * .6) < 1e-9
    assert abs(prepared["statistics"]["ip"]["weighted_combos_after"] - 6 * .9) < 1e-9

    prefix = BASE.split("*** FLOP", 1)[0]
    enlarged = prefix.replace("raises $0.1 to $0.2","raises $0.2 to $0.3").replace("bb11: calls $0.1","bb11: calls $0.2")
    assert parse(mcp, check_down(enlarged, "$0.65"), range_set="100bb")["ready_to_prepare"]
    three = prefix.replace("bb11: calls $0.1", "bb11: raises $0.4 to $0.6\nHero: calls $0.4")
    three_report = parse(mcp, check_down(three, "$1.25"), range_set="100bb")
    assert three_report["ready_to_prepare"] and three_report["preflop_line"]["pot_type"] == "3BP"
    assert three_report["prepare_spot_input"]["ip_path"][-1] == {"spot":"BTN open vs BB 3-bet","action":"c"}
    bb_raise = [row for row in three_report["preflop_line"]["actions"] if row["kind"] == "raise"][-1]
    assert (bb_raise["raise_increment_cents"], bb_raise["paid_delta_cents"], bb_raise["raise_to_cents"]) == (40, 50, 60)
    four = three.replace("Hero: calls $0.4", "Hero: raises $0.9 to $1.5\nbb11: calls $0.9")
    four_report = parse(mcp, check_down(four, "$3.05"), range_set="100bb")
    assert four_report["ready_to_prepare"] and four_report["preflop_line"]["pot_type"] == "4BP"
    assert four_report["prepare_spot_input"]["oop_path"][-1] == {"spot":"BB 3-bet vs BTN 4-bet","action":"c"}
    five = four.replace("bb11: calls $0.9", "bb11: raises $1.5 to $3\nHero: calls $1.5")
    missing_five = parse(mcp, check_down(five, "$6.05"), range_set="100bb")
    assert reasons(missing_five) == {"SPOT_NOT_FOUND"} and missing_five["prepare_spot_input"] is None

    fewer = BASE
    for label in ("utg22", "hj33", "co44"):
        fewer = "\n".join(line for line in fewer.splitlines() if label not in line)
        assert not parse(mcp, fewer, range_set="100bb")["ready_to_prepare"]
        proxy = parse(mcp, fewer, range_set="100bb", allow_shorthanded_6max_proxy=True)
        assert proxy["ready_to_prepare"]
        assert "SHORT_HANDED_CHART_APPROXIMATION" in {item["code"] for item in proxy["warnings"]}

    limp_down = prefix.replace("Hero: raises $0.1 to $0.2", "Hero: calls $0.1").replace("bb11: calls $0.1", "bb11: checks")
    unsupported = parse(mcp, check_down(limp_down, "$0.25"), range_set="100bb")
    assert reasons(unsupported) == {"UNSUPPORTED_PREFLOP_LINE"}
    assert "limp" in unsupported["preflop_line"]["context"]

    squeeze = prefix.split("utg22: folds", 1)[0] + """utg22: raises $0.1 to $0.2
hj33: calls $0.2
co44: folds
Hero: raises $0.6 to $0.8
sb66: folds
bb11: folds
utg22: calls $0.6
hj33: folds
"""
    squeeze = check_down(squeeze, "$1.95").replace("bb11: checks","utg22: checks")
    unsupported = parse(mcp, squeeze, range_set="100bb")
    assert unsupported["flop_player_count"] == 2 and unsupported["accounting_status"] == "MATCH"
    assert "squeeze" in unsupported["preflop_line"]["context"]
    assert unsupported["prepare_spot_input"] is None and "UNSUPPORTED_PREFLOP_LINE" in reasons(unsupported)

    odd = prefix.replace("$0.05/$0.1", "$0.03/$0.07")
    odd = odd.replace("posts small blind $0.05","posts small blind $0.03")
    odd = odd.replace("posts big blind $0.1","posts big blind $0.07")
    odd = odd.replace("raises $0.1 to $0.2","raises $0.07 to $0.14").replace("calls $0.1","calls $0.07")
    unsupported_chips = parse(mcp, check_down(odd, "$0.31"), range_set="100bb")
    assert reasons(unsupported_chips) == {"CHIP_CONVERSION_UNSUPPORTED"}
    assert unsupported_chips["solver_root"]["starting_pot_chips"] is None
    assert unsupported_chips["prepare_spot_input"] is None

    original = chart.read_bytes()
    version = copy.deepcopy(CHART)
    version["version"] = "mock-line-v2"
    chart.write_text(json.dumps(version), encoding="utf-8")
    mcp.call("prepare_spot", args, error="RANGE_SOURCE_CHANGED")
    chart.write_bytes(original)
    return prepared, result["solver_root"]


def check_solver(mcp, prepared, root):
    options = {"oop":{"bet":[],"raise":[]},"ip":{"bet":[],"raise":[]}}
    solution = mcp.run_job("solve_spot", {
        "schema_version":"1.0","street":"flop","board":root["board"],
        "starting_pot_bb":root["starting_pot_bb"],"effective_stack_bb":root["effective_stack_bb"],
        "prepared_range_id":prepared["prepared_range_id"],"rake":{"rate":0,"cap_bb":0},
        "tree":{"flop":options,"turn":options,"river":options,"add_allin_threshold":0,
                "force_allin_threshold":0,"merging_threshold":0},
        "settings":{"compression":False,"target_pct_pot":1,"max_iterations":5,"time_limit_s":10}
    })
    assert solution["target_reached"] and not solution["partial"]
    data = mcp.run_job("query_solution", {"solution_id":solution["solution_id"],"node_path":[],"combo":"JJ"})
    assert data["street"] == "flop" and data["combos"]
    assert data["range_provenance"]["source_sha256"] == prepared["range_source"]["sha256"]
    assert data["range_provenance"]["prepared_range_id"] == prepared["prepared_range_id"]


def main():
    with TemporaryDirectory(prefix="phase4c-mapping-") as temp:
        root = Path(temp)
        chart = root / "n8_rc_100bb_v1.0.json"
        chart.write_text(json.dumps(CHART), encoding="utf-8")
        appdata = root / "appdata"
        env = dict(os.environ, LOCALAPPDATA=str(appdata), PERSONAL_SOLVER_RANGES_DIR=str(root))
        with McpClient(EXE, env) as mcp:
            assert parse(mcp, BASE)["available_range_sets"] == ["100bb"]
            assert not appdata.exists(), "Parse wrote into cache"
            prepared, flop = check_lines(mcp, chart)
            check_solver(mcp, prepared, flop)
    print("PASS: exact synthetic chart mapping, source guard, prepare, bounded flop solve and query")


if __name__ == "__main__":
    main()
