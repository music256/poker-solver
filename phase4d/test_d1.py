"""Bounded synthetic D1 regression. The independent oracle uses only Python stdlib."""
import argparse
import copy
from fractions import Fraction
import math
from pathlib import Path
from tempfile import TemporaryDirectory

from compare_d1 import compare
from d1_common import DECK, HERE, call_payoffs, expand, holding, load_json, outcomes, save_json
from run_4d_local_validation import run


def close(actual, expected, tolerance):
    assert math.isclose(actual, float(expected), rel_tol=0, abs_tol=tolerance), (actual, str(expected), tolerance)


def independent():
    assert len(expand("AA")) == 6
    assert len(expand("AKs")) == 4
    assert len(expand("AKo")) == 12
    assert len(expand("AA,AKs:0.5,AKo:0.25", ["Ac", "Kd"])) == 12
    blocker_example = expand("AA,AKs:0.5,AKo:0.25", ["Ac", "Kd"])
    close(sum(float(v) for v in blocker_example.values()), 5.75, 1e-6)
    assert len(set(DECK) - set(["2c", "3d", "4h", "9s", "As", "Ad", "Ks", "Kd"])) == 44
    turn = outcomes("AsAd", {"KsKd": "0.75", "AhAc": "0.25"}, ["2c", "3d", "4h", "9s"])
    assert turn == [Fraction(63, 88), Fraction(3, 88), Fraction(1, 4)]
    assert sum(turn) == 1 and turn[0] + turn[2] / 2 == Fraction(37, 44)
    terminal, rake = call_payoffs(1500, 500, .1, 100)
    assert terminal == (1400, -500, 450) and rake == 100
    assert Fraction(500, 2000 - rake) == Fraction(5, 19)
    return {"class_counts": {"AA": 6, "AKs": 4, "AKo": 12}, "board_blocked_combos": 12,
            "board_blocked_weighted_total": 5.75, "fixed_pair_legal_rivers": 44,
            "turn_weighted_wlt": list(map(str, turn)), "turn_equity": "37/44",
            "rake_chips": 100, "wlt_call_payoffs_chips": list(map(str, terminal)), "break_even_equity": "5/19"}


def rake_evidence(book, evidence):
    case = book["analytic"]
    expected = case["expected"]
    nodes = evidence["nodes"]
    root, facing = nodes["river-root"], nodes["river-facing-bet"]
    assert root["available_actions"] == ["Check", "AllIn(500)"]
    assert facing["available_actions"] == ["Fold", "Call"]
    assert nodes["river-call"]["node_type"] == nodes["river-fold"]["node_type"] == "terminal"
    close(nodes["river-call"]["pot_bb"], 20, 1e-9)
    close(nodes["river-fold"]["pot_bb"], 15, 1e-9)
    root_combo = root["combos"][0]
    assert root_combo["action_frequencies"][1] > 0 and root_combo["normalized_weight"] > 0
    assert root["current_player"] == "oop" and facing["current_player"] == "ip"
    board = root["current_board"]
    w, loss, tie = outcomes(expected["root_oop_combo"], expand(case["input"]["ranges"]["ip"], board), board)
    root_eq = w + tie / 2
    assert root_eq == Fraction(expected["root_equity"])
    close(root_combo["equity"], root_eq, 1e-6)
    assert len(facing["opponent_support"]) == 1 and min(facing["opponent_support"].values()) > 0
    payoffs, _ = call_payoffs(1500, 500, .1, 100)
    measurements = {}
    for combo, ev in expected["call_ev_bb"].items():
        row = next(item for item in facing["combos"] if holding(item["combo"]) == holding(combo))
        assert row["normalized_weight"] > 0
        probs = outcomes(combo, {"QsJd": "1"}, board)
        assert sum(p * payoff for p, payoff in zip(probs, payoffs)) / 100 == Fraction(str(ev))
        close(row["equity"], probs[0] + probs[2] / 2, 1e-6)
        close(row["action_ev_bb"][0], 0, 1e-7)
        close(row["action_ev_bb"][1], ev, .01)
        measurements[combo] = {"actual_fold_call_ev_bb": row["action_ev_bb"],
                               "expected_fold_call_ev_bb": [0, ev], "actual_equity": row["equity"],
                               "expected_equity": str(probs[0] + probs[2] / 2)}
    assert next(r for r in facing["combos"] if holding(r["combo"]) == holding("KhQs"))["action_ev_bb"] == [None, None]
    assert all(holding(row["combo"]) != holding("AcKc") for row in facing["combos"])
    return {"root_equity_actual": root_combo["equity"], "root_equity_expected": str(root_eq),
            "bet_frequency": root_combo["action_frequencies"][1], "call_ev": measurements}


def small_evidence(book, label, record):
    assert record["fixed_iterations"], record["solve"]["stop_reason"]
    nodes = record["nodes"]
    for name, node in nodes.items():
        if name.endswith("-facing-raise"):
            assert {"Fold", "Call"} <= set(node["available_actions"])
        if name.endswith("-chance"):
            assert node["node_type"] == "chance"
            assert set(node["possible_cards"]).isdisjoint(node["current_board"])
        if node["node_type"] == "decision" and node["range_equity"] is not None:
            assert 0 <= node["range_equity"] <= 1.000001
    assert nodes["river-call"]["node_type"] == nodes["river-fold"]["node_type"] == "terminal"
    assert nodes["river-call"]["pot_bb"] == 16 and nodes["river-fold"]["pot_bb"] == 12
    if label == "small-turn":
        root = nodes["turn-root"]
        for row in root["combos"]:
            if row["normalized_weight"] > 0:
                w, _, tie = outcomes(row["combo"], record["identity"]["ranges"]["ip"], root["current_board"])
                close(row["equity"], w + tie / 2, 1e-6)
    if label == "small-river":
        # This is a comparator unit test with controlled mutations, not a WASM run.
        twin = copy.deepcopy(record)
        twin["implementation"] = "wasm"
        twin["provenance"] = dict.fromkeys(("engine_revision_evidence", "runtime_build_evidence", "raw_export_evidence"),
                                          "unit-test duplicate evidence only")
        clean = compare(book, label, record, twin)
        assert clean["status"] == "PASS", clean["missing"][:3] + clean["mismatches"][:3]
        pivot = twin["nodes"]["river-root"]["combos"][0]
        pivot["action_ev_bb"][0] += 2
        assert compare(book, label, record, twin)["status"] == "FAIL"
        twin["identity"]["engine_revision"] = None
        assert compare(book, label, record, twin)["status"] == "INCONCLUSIVE"


def execute(exe, output):
    output.mkdir(parents=True, exist_ok=False)
    book = load_json(HERE / "fixtures.json")
    results = independent()
    analytic = run(exe, book, book["analytic"], "analytic", output / "analytic", bounded=True)
    results["reachable_rake"] = rake_evidence(book, analytic)
    for label in ("small-flop", "small-turn", "small-river"):
        native = run(exe, book, book["fixtures"][label], label, output / label, bounded=True)
        small_evidence(book, label, native)
        results[label] = {"iterations": native["solve"]["iterations"], "status": native["status"],
                          "runtime_s": native["runtime_s"], "samples": list(native["nodes"])}
    save_json(output / "analytic-checks.json", results)
    print("PASS: independent D1 math, reachable capped-rake and fold EV, bounded Native suite, comparator checks")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, required=True)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if args.output is None:
        with TemporaryDirectory(prefix="d1-ci-") as cache:
            execute(args.exe, Path(cache) / "tests")
    else:
        execute(args.exe, args.output)
