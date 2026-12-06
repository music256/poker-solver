"""Compare D1 Native and WASM evidence against the committed strict fixture lock."""
import argparse
import csv
import math
from pathlib import Path

from d1_common import HERE, canonical_board, chips, expand, hash_json, holding, load_json, lock, save_json


def compare(book, label, native, wasm):
    case = book["fixtures"][label]
    expected = lock(book, case)
    problems, missing, notes, checks = [], [], [], []

    def measure(sample, combo, metric, left, right, limit, details=None, investigate=True):
        if any(type(x) not in {float, int} or not math.isfinite(x) for x in (left, right)):
            missing.append(f"{sample}/{combo}: {metric}")
            return
        delta = abs(left - right)
        flag = delta > limit
        checks.append(dict(sample=sample, combo=combo, metric=metric, native=left, wasm=right,
                           delta=delta, limit=limit, flagged=flag, investigate=investigate, details=details))
        if flag and investigate:
            problems.append(f"{sample}/{combo}: {metric} delta {delta:g} > {limit:g}")

    for name, record in (("native", native), ("wasm", wasm)):
        if record.get("schema") != "d1-evidence-v1" or record.get("implementation") != name or record.get("fixture") != label:
            missing.append(f"{name}: evidence schema/implementation/fixture")
        if name == "wasm" and not all(record.get("provenance", {}).get(k) for k in
                                      ("engine_revision_evidence", "runtime_build_evidence", "raw_export_evidence")):
            missing.append("wasm: build/engine/export provenance")
        actual = record.get("identity") or {}
        for key, want in expected.items():
            if key not in actual or actual[key] is None:
                missing.append(f"{name}.identity.{key}")
                continue
            got = actual[key]
            if key == "board":
                got = canonical_board(got)
            if key == "ranges":
                try:
                    got = {side: expand(values if isinstance(values, str) else ",".join(
                        f"{combo}:{weight}" for combo, weight in values.items()), expected["board"])
                           for side, values in got.items()}
                except (TypeError, ValueError, AttributeError, ArithmeticError):
                    problems.append(f"{name}: invalid physical combo evidence")
                    continue
            if got != want:
                problems.append(f"{name}: locked identity differs at {key}")
        if record.get("identity_sha256") != hash_json(actual) or not record.get("input_sha256"):
            missing.append(f"{name}: raw input and canonical identity hashes")
        solve = record.get("solve") or {}
        for field, value in (("iterations", expected["requested_iterations"]),
                             ("stop_reason", "MAX_ITERATIONS_REACHED"), ("actual_compression", "float32"),
                             ("engine_commit", expected["engine_revision"])):
            if solve.get(field) is None:
                missing.append(f"{name}.solve.{field}")
            elif solve[field] != value:
                if field in {"iterations", "stop_reason"}:
                    missing.append(f"{name}: ineligible for fixed-iteration screen at {field}: {solve[field]}")
                else:
                    problems.append(f"{name}: fixed-iteration run differs at {field}")
        if solve.get("cache_hit") is not False:
            missing.append(f"{name}: fresh run evidence")
        required = ("exploitability_chips", "exploitability_bb", "exploitability_pct_pot")
        if (any(not finite(solve.get(field)) for field in required)
                or not solve.get("convergence_history")):
            missing.append(f"{name}: exploitability units/trajectory")
        else:
            x = solve["exploitability_chips"]
            if (not math.isclose(x / 100, solve["exploitability_bb"], abs_tol=1e-6, rel_tol=1e-6)
                    or not math.isclose(100 * x / expected["pot_chips"], solve["exploitability_pct_pot"],
                                        abs_tol=1e-6, rel_tol=1e-6)):
                problems.append(f"{name}: inconsistent exploitability units")
            history = solve["convergence_history"]
            if (any(not isinstance(point.get("iteration"), int) or not finite(point.get("chips")) for point in history)
                    or history[0].get("iteration") != 0 or history[-1].get("iteration") != solve.get("iterations")
                    or any(a["iteration"] >= b["iteration"] for a, b in zip(history, history[1:]))
                    or not math.isclose(history[-1]["chips"], x, abs_tol=1e-6)):
                problems.append(f"{name}: incomplete or inconsistent iteration trajectory")

    if problems or missing:
        return outcome(problems, missing, notes, checks, "INCONCLUSIVE" if not problems else "FAIL")

    P = expected["pot_chips"] / 100
    for sample, path in expected["sample_paths"].items():
        ordered = [record.get("nodes", {}).get(sample) for record in (native, wasm)]
        if not all(isinstance(n, dict) for n in ordered):
            missing.append(f"{sample}: required sampled node")
            continue
        a, b = ordered
        section_problems, section_missing = len(problems), len(missing)
        for field in ("node_path", "node_type", "current_board", "pot_bb", "effective_stack_bb", "ev_baseline"):
            if any(n.get(field) is None for n in ordered):
                missing.append(f"{sample}.{field}")
                continue
            values = [n[field] for n in ordered]
            if field == "current_board":
                values = [canonical_board(value) for value in values]
            if field in ("pot_bb", "effective_stack_bb"):
                try:
                    values = [chips(value) for value in values]
                except (ValueError, ArithmeticError):
                    problems.append(f"{sample}.{field}: non-integer chip amount")
                    continue
            if values[0] != values[1] or (field == "node_path" and values[0] != path) or (
                    field == "ev_baseline" and values[0] != expected["ev_baseline"]):
                problems.append(f"{sample}.{field}: exact mismatch")
        if len(missing) != section_missing or len(problems) != section_problems:
            continue
        if not path and (canonical_board(a["current_board"]) != expected["board"]
                         or chips(a["pot_bb"]) != expected["pot_chips"]
                         or chips(a["effective_stack_bb"]) != expected["stack_chips"]):
            problems.append(f"{sample}: root board/pot/stack differs from the lock")
            continue
        if a["node_type"] == "chance":
            if any(n.get("possible_cards") is None for n in ordered):
                missing.append(f"{sample}: possible chance cards")
            elif set(a["possible_cards"]) != set(b["possible_cards"]):
                problems.append(f"{sample}: chance cards differ")
            continue
        if a["node_type"] == "terminal":
            continue
        if a["node_type"] != "decision":
            problems.append(f"{sample}: unknown node type")
            continue
        if any(n.get("available_actions") is None or n.get("current_player") is None or
               n.get("opponent_support") is None or not isinstance(n.get("combos"), list) for n in ordered):
            missing.append(f"{sample}: decision support/actions/combos")
            continue
        if a["available_actions"] != b["available_actions"] or a["current_player"] != b["current_player"]:
            problems.append(f"{sample}: action amounts/order/acting player differ")
            continue
        try:
            rows = [{combo_id(row): row for row in n["combos"]
                     if not set(holding(row["combo"])).intersection(n["current_board"])} for n in ordered]
        except (KeyError, ValueError):
            missing.append(f"{sample}: invalid combo data")
            continue
        root_rows = {combo for combo in expected["ranges"][a["current_player"]]
                     if not set(holding(combo)).intersection(a["current_board"])}
        if any(set(r) != root_rows for r in rows):
            problems.append(f"{sample}: legal physical combo set differs")
            continue
        if any(not finite(row.get("normalized_weight")) or row["normalized_weight"] < 0
               for table in rows for row in table.values()):
            missing.append(f"{sample}: normalized combo mass")
            continue
        supported = [sum(row["normalized_weight"] for row in table.values()) > 0 for table in rows]
        if supported == [False, False] and path:
            notes.append(f"{sample}: structural evidence only, zero compatible combo mass on both sides")
            continue
        measure(sample, "", "range_ev_bb", a.get("range_ev_bb"), b.get("range_ev_bb"), max(.01, .001 * P))
        if not path:
            measure(sample, "", "range_equity", a.get("range_equity"), b.get("range_equity"), .001)
        compared = 0
        width = len(a["available_actions"])
        for combo in sorted(rows[0]):
            x, y = [r[combo] for r in rows]
            weights = [x.get("weight"), y.get("weight")]
            if not all(finite(v) and 0 <= v <= 1 for v in weights):
                missing.append(f"{sample}/{combo}: missing/invalid combo weight")
                continue
            for row in (x, y):
                if finite(row.get("normalized_weight")) and row["normalized_weight"] > 0:
                    frequencies = row.get("action_frequencies") or []
                    if len(frequencies) != width or not all(finite(f) and 0 <= f <= 1 for f in frequencies):
                        missing.append(f"{sample}/{combo}: finite frequencies of legal reachable combo")
                    elif not math.isclose(sum(frequencies), 1, rel_tol=0, abs_tol=1e-5):
                        problems.append(f"{sample}/{combo}: frequency sum differs from one")
            reaches = [x.get("reach"), y.get("reach")]
            units = [x.get("reach_units"), y.get("reach_units")]
            comparable = all(finite(v) for v in reaches) and units[0] and units[0] == units[1]
            if not path and all(finite(r.get("normalized_weight")) and r["normalized_weight"] > 0 for r in (x, y)):
                measure(sample, combo, "root_combo_equity", x.get("equity"), y.get("equity"), .001)
            if min(weights) < .05 or (comparable and min(reaches) < .01):
                continue
            if x["normalized_weight"] == 0 and y["normalized_weight"] == 0:
                notes.append(f"{sample}/{combo}: zero compatible mass on both sides")
                continue
            vectors = [row.get(field) or [] for row in (x, y)
                       for field in ("action_ev_bb", "action_frequencies", "ev_loss_bb")]
            if not all(len(v) == width and all(finite(t) for t in v) for v in vectors) or not width:
                missing.append(f"{sample}/{combo}: meaningful EV, EV loss or frequency evidence")
                continue
            ev_a, freq_a, loss_a, ev_b, freq_b, loss_b = vectors
            compared += 1
            ranking = [sorted(range(width), key=lambda i: ev[i], reverse=True) for ev in (ev_a, ev_b)]
            gaps = [ev[r[0]] - ev[r[1]] if width > 1 else None for ev, r in zip((ev_a, ev_b), ranking)]
            decisive = width > 1 and all(gap > max(.05, .005 * P) for gap in gaps)
            details = {"weights": weights, "reach": reaches,
                       "reach_basis": units[0] if comparable else "weight-only proxy / reach unknown",
                       "gaps_bb": gaps, "opponent_support": [a["opponent_support"], b["opponent_support"]],
                       "frequencies": [freq_a, freq_b], "ev_loss_bb": [loss_a, loss_b]}
            if decisive and ranking[0][0] != ranking[1][0]:
                problems.append(f"{sample}/{combo}: different decisive best actions")
                checks.append(dict(sample=sample, combo=combo, metric="decisive_best_action", flagged=True,
                                   native=a["available_actions"][ranking[0][0]], wasm=a["available_actions"][ranking[1][0]],
                                   details=details, investigate=True))
            for idx, token in enumerate(a["available_actions"]):
                measure(sample, combo, f"{token} action EV bb", ev_a[idx], ev_b[idx], max(.02, .002 * P), details)
                measure(sample, combo, f"{token} frequency pp", 100 * freq_a[idx], 100 * freq_b[idx], 10,
                        details, investigate=decisive)
        if not compared:
            notes.append(f"{sample}: no combos met the meaningful threshold")
    return outcome(problems, missing, notes, checks, "PASS" if not problems and not missing else
                   "FAIL" if problems else "INCONCLUSIVE")


def finite(x):
    return type(x) in {float, int} and math.isfinite(x)


def combo_id(row):
    return "".join(holding(row["combo"]))


def outcome(problems, missing, notes, measurements, status):
    return {"schema": "d1-comparison-v1", "status": status, "mismatches": problems, "missing": missing,
            "notes": notes, "measurements": measurements}


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--fixture", choices=["small-flop", "small-turn", "small-river", "medium"], required=True)
    p.add_argument("--native", type=Path, required=True)
    p.add_argument("--wasm", type=Path, required=True)
    p.add_argument("--output", type=Path, required=True)
    args = p.parse_args()
    book = load_json(HERE / "fixtures.json")
    native, wasm = load_json(args.native), load_json(args.wasm)
    raw_hashes = {name: hash_json(record) for name, record in (("native", native), ("wasm", wasm))}
    if wasm.get("capture_format") == "d1-browser-raw-v1" and isinstance(wasm.get("identity"), dict):
        wasm["identity_sha256"] = hash_json(wasm["identity"])
    result = compare(book, args.fixture, native, wasm)
    result["input_evidence_sha256"] = raw_hashes
    result["convergence"] = {
        name: {field: (sample.get("solve") or {}).get(field) for field in (
            "iterations", "stop_reason", "target_reached", "exploitability_chips", "exploitability_bb",
            "exploitability_pct_pot", "convergence_history")}
        for name, sample in (("native", native), ("wasm", wasm))
    }
    args.output.mkdir(parents=True, exist_ok=False)
    save_json(args.output / "comparison.json", result)
    fields = ["sample", "combo", "metric", "native", "wasm", "delta", "limit", "flagged", "investigate"]
    with (args.output / "comparison.csv").open("w", newline="", encoding="utf-8") as output:
        writer = csv.DictWriter(output, fields, extrasaction="ignore")
        writer.writeheader()
        writer.writerows(result["measurements"])
    print(f"{args.fixture}: {result['status']} ({len(result['mismatches'])} mismatches, {len(result['missing'])} missing)")
    return {"PASS": 0, "FAIL": 1, "INCONCLUSIVE": 2}[result["status"]]


if __name__ == "__main__":
    raise SystemExit(main())
