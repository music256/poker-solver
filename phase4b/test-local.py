"""Offline only. This script requires an independently supplied private manifest."""

import argparse
from collections import defaultdict
from decimal import Decimal
from hashlib import sha256
from itertools import combinations
import json
import math
import os
from pathlib import Path
import shutil
import tempfile

from mcp_test_client import McpClient


STAT_KEYS = (
    "hand_classes", "physical_combos_before", "physical_combos_after",
    "weighted_combos_before", "weighted_combos_after",
)
PLAYERS = ("oop", "ip")
RANKS = "23456789TJQKA"
SUITS = "cdhs"
ALL_CARDS = [rank + suit for rank in RANKS for suit in SUITS]
CLASSES = defaultdict(list)


def canonical(combo):
    cards = sorted((combo[:2], combo[2:]), key=ALL_CARDS.index, reverse=True)
    assert cards[0] != cards[1], "duplicate card"
    return "".join(cards)


for low, high in combinations(ALL_CARDS, 2):
    name = high[0] + low[0]
    if high[0] != low[0]:
        name += "s" if high[1] == low[1] else "o"
    CLASSES[name].append(high + low)


def unique_object(pairs):
    result = dict(pairs)
    assert len(result) == len(pairs), "duplicate JSON key"
    return result


def verify_sources(directory, manifest):
    sources = {}
    for set_name, spec in manifest["sources"].items():
        path = directory / spec["filename"]
        data = path.read_bytes()
        assert sha256(data).hexdigest() == spec["sha256"], f"{set_name} source hash mismatch"
        doc = json.loads(data, parse_float=Decimal, object_pairs_hook=unique_object)
        assert doc["version"] == spec["version"], f"{set_name} version mismatch"
        assert all(isinstance(doc[field], str) and doc[field] for field in ("version", "date", "source"))
        assert all(isinstance(doc[field], dict) for field in ("meta", "legend"))
        assert "codename" not in doc or isinstance(doc["codename"], str)
        assert len(doc["spots"]) == spec["spot_count"]
        assert sum(map(len, doc["spots"].values())) == spec["hand_spot_records"]
        for spot in doc["spots"].values():
            assert isinstance(spot, dict) and spot, f"{set_name} invalid spot"
            for hand, actions in spot.items():
                assert hand in CLASSES and isinstance(actions, dict) and set(actions) <= set("jrcf")
                assert all(type(value) in (int, Decimal) and 0 <= value <= 100 for value in actions.values())
                assert sum(actions.values()) == 100
        sources[set_name] = doc["spots"]
    a, b = map(lambda name: set(sources[name]), ("100bb", "200bb"))
    assert [len(a & b), len(a - b), len(b - a)] == manifest["shared_and_exclusive"]
    return sources


def independent_ranges(spot, case):
    request = case["prepare"]
    board = set(request["board"])
    resolved = {}
    for player in PLAYERS:
        stats = dict.fromkeys(STAT_KEYS, 0)
        observed = {}
        tokens = []
        for hand, combos in sorted(CLASSES.items()):
            weight = Decimal(1)
            for action in request[player + "_path"]:
                row = spot[action["spot"]].get(hand, {"f": 100})
                weight *= Decimal(row.get(action["action"], 0)) / 100
            legal = [combo for combo in combos if not {combo[:2], combo[2:]} & board]
            if weight:
                stats["hand_classes"] += 1
                stats["physical_combos_before"] += len(combos)
                stats["physical_combos_after"] += len(legal)
                stats["weighted_combos_before"] += weight * len(combos)
                stats["weighted_combos_after"] += weight * len(legal)
                tokens.extend(name + ":" + format(weight.normalize(), "f") for name in (
                    [hand] if len(legal) == len(combos) else legal
                ))
            for combo in legal:
                observed[combo] = weight
        for key, expected in zip(STAT_KEYS, case["stats"][player], strict=True):
            assert stats[key] == Decimal(str(expected)), (case["label"], player, key)
        for combo, expected in case["weights"][player].items():
            assert observed[canonical(combo)] == Decimal(str(expected)), (case["label"], player, "combo weight")
        for combo in case.get("positive_combos", {}).get(player, []):
            assert observed[canonical(combo)] > 0, (case["label"], player, "surviving combo")
        resolved[player] = ",".join(tokens)
    return resolved


def verify_prepared(mcp, case):
    response = mcp.call("prepare_spot", case["prepare"])
    assert response["status"] == "OK" and response["prepared_range_id"]
    for player in PLAYERS:
        for key, expected in zip(STAT_KEYS, case["stats"][player], strict=True):
            actual = response["statistics"][player][key]
            if key.startswith("weighted_"):
                assert math.isclose(actual, expected, rel_tol=0, abs_tol=1e-6), (case["label"], player, key)
            else:
                assert actual == expected, (case["label"], player, key)
        observed = {row["combo"]: row["weight"] for row in response["inspected_combos"][player]}
        for combo, expected in case["weights"][player].items():
            assert math.isclose(observed[canonical(combo)], expected, rel_tol=0, abs_tol=1e-12)
        for combo in case.get("positive_combos", {}).get(player, []):
            assert observed[canonical(combo)] > 0
    reordered = dict(case["prepare"], board=case["prepare"]["board"][::-1])
    assert mcp.call("prepare_spot", reordered)["prepared_range_id"] == response["prepared_range_id"]
    return response["prepared_range_id"]


def write_new(path, value):
    temporary = path.with_suffix(".tmp")
    temporary.write_text(json.dumps(value, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    temporary.replace(path)


def benchmark(case, resolved, template):
    record = {
        "label": case["label"],
        "prepare_spot": case["prepare"],
        "resolved_ranges": resolved,
        "method": "product_of_raw_action_frequencies",
        "starting_pot_bb": None,
        "effective_stack_postflop_bb": None,
        "parity": "NOT RUN",
    }
    if template is not None:
        request = json.loads(template.read_bytes())
        assert request["operation"] == "solve_spot" and request["input"]["street"] == "flop"
        input_ = request["input"]
        assert set(input_["board"]) == set(case["prepare"]["board"]), "benchmark template board mismatch"
        input_.pop("prepared_range_id", None)
        input_["ranges"] = resolved
        input_["range_source"] = "benchmark"
        record["starting_pot_bb"] = input_["starting_pot_bb"]
        record["effective_stack_postflop_bb"] = input_["effective_stack_bb"]
        record["solve_request"] = request
    return record


def verify_mcp(exe, ranges, manifest):
    with tempfile.TemporaryDirectory(prefix="phase4b-local-") as directory:
        root = Path(directory)
        installs = root / "ranges"
        installs.mkdir()
        for source in manifest["sources"].values():
            filename = source["filename"]
            shutil.copyfile(ranges / filename, installs / filename)
        environment = dict(os.environ, LOCALAPPDATA=str(root / "appdata"), PERSONAL_SOLVER_RANGES_DIR=str(installs))
        with McpClient(exe, environment) as mcp:
            listing = {item["range_set"]: item for item in mcp.call("list_ranges")["range_sets"]}
            for set_name, source in manifest["sources"].items():
                for key in ("sha256", "version", "spot_count", "hand_spot_records"):
                    assert listing[set_name][key] == source[key], (set_name, key)
                assert listing[set_name]["validation"] == "valid"
            ids = [verify_prepared(mcp, case) for case in manifest["cases"]]
            base = manifest["cases"][0]["prepare"]
            patched = dict(base, range_override=manifest["override"])
            overridden = mcp.call("prepare_spot", patched)
            assert overridden["override_audit"]["enabled"] and overridden["prepared_range_id"] != ids[0]
            verify_sources(installs, manifest)
        with McpClient(exe, environment) as mcp:
            for case, prepared_id in zip(manifest["cases"], ids, strict=True):
                # Deliberately no solve settings: reach validation after ID integrity
                # and live source verification, without starting a real-range solve.
                result = mcp.send("tools/call", {"name":"solve_spot","arguments":{
                    "board": case["prepare"]["board"], "prepared_range_id": prepared_id,
                }})
                payload = json.loads(result["content"][0]["text"])
                assert result["isError"] and "error_code" not in payload and payload["error"].startswith("INVALID_INPUT")
            source = manifest["sources"][base["range_set"]]
            altered = json.loads((installs / source["filename"]).read_bytes())
            altered["version"] += "-local-validation-copy"
            write_new(installs / "replacement.json", altered)
            write_new(installs / "range-config.json", {
                "schema_version": "1.0",
                "range_sets": {base["range_set"]: {
                    "nominal_stack_bb": int(base["range_set"][:-2]), "file": "replacement.json",
                }},
            })
            mcp.call("solve_spot", {"board": base["board"], "prepared_range_id": ids[0]}, error="RANGE_SOURCE_CHANGED")
            listed = mcp.call("list_ranges", {"range_set": base["range_set"]})["range_sets"][0]
            assert listed["version"] == altered["version"] and listed["sha256"] != source["sha256"]
            assert mcp.call("prepare_spot", base)["prepared_range_id"] != ids[0]
        verify_sources(ranges, manifest)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ranges-dir", type=Path, default=os.getenv("PERSONAL_SOLVER_RANGES_DIR"))
    parser.add_argument("--manifest", type=Path, required=True)
    parser.add_argument("--output-dir", type=Path, required=True)
    parser.add_argument("--exe", type=Path)
    parser.add_argument("--solve-template", type=Path)
    args = parser.parse_args()
    if args.ranges_dir is None:
        if args.exe is None:
            parser.error("supply --ranges-dir, PERSONAL_SOLVER_RANGES_DIR, or --exe")
        args.ranges_dir = args.exe.resolve().parent / "ranges"
    manifest = json.loads(args.manifest.read_bytes())
    before = verify_sources(args.ranges_dir, manifest)
    print("PASS: local source hashes, unique keys, all records and shared/exclusive spots")
    args.output_dir.mkdir(parents=True, exist_ok=True)
    for case in manifest["cases"]:
        resolved = independent_ranges(before[case["prepare"]["range_set"]], case)
        print(f"PASS: {case['label']} independent exact-decimal Golden check")
        if case["label"] == "F01.5":
            write_new(args.output_dir / "corrected-f01.5-benchmark.json", benchmark(case, resolved, args.solve_template))
    if args.exe:
        verify_mcp(args.exe.resolve(), args.ranges_dir, manifest)
        print("PASS: actual charts through prepare_spot, restart, override, source isolation and remapping")
    else:
        print("NOT RUN: Windows executable MCP checks (--exe omitted)")


if __name__ == "__main__":
    main()
