"""Public acceptance for one completed synthetic Rush & Cash hand at a time."""

import os
from pathlib import Path
import sys
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "phase4b"))
from mcp_test_client import McpClient


EXE = Path(os.environ.get("PERSONAL_SOLVER_EXE", ROOT / "dist/personal-solver.exe")).resolve()
BASE = """Poker Hand #RC101: Hold'em No Limit ($0.05/$0.1) - 2026/01/01 10:00:00
Table 'RushAndCashTest' 6-max Seat #5 is the button
Seat 1: bb11 ($21.3 in chips)
Seat 2: utg22 ($13 in chips)
Seat 3: hj33 ($15 in chips)
Seat 4: co44 ($16 in chips)
Seat 5: Hero ($8.6 in chips)
Seat 6: sb66 ($10 in chips)
sb66: posts small blind $0.05
bb11: posts big blind $0.1
*** HOLE CARDS ***
Dealt to bb11
Dealt to Hero [Ah Kc]
utg22: folds
hj33: folds
co44: folds
Hero: raises $0.1 to $0.2
sb66: folds
bb11: calls $0.1
*** FLOP *** [3d Jc 5h]
bb11: checks
Hero: bets $0.3
bb11: calls $0.3
*** TURN *** [3d Jc 5h] [7s]
bb11: checks
Hero: checks
*** RIVER *** [3d Jc 5h 7s] [Td]
bb11: bets $0.5
Hero: raises $0.5 to $1
bb11: calls $0.5
*** SHOWDOWN ***
Hero collected $2.9 from pot
*** SUMMARY ***
Total pot $3.05 | Rake $0.1 | Jackpot $0.02 | Bingo $0.01 | Fortune $0 | Tax $0.02
Board [3d Jc 5h 7s Td]
Seat 5: Hero (button) collected ($2.9)
"""


def reasons(result):
    return {item["code"] for item in result["blocking_reasons"]}


def parse(mcp, hand, code=None, **options):
    rpc = mcp.send("tools/call", {"name": "parse_hand_history", "arguments": {"hand_history": hand, **options}})
    import json
    result = json.loads(rpc["content"][0]["text"])
    assert result.get("error_code") == code, (result.get("error_code"), result.get("line"))
    assert rpc["isError"] is (code is not None)
    assert result["auto_solve"] is False
    return result


def null_root(value):
    assert value["ready_to_prepare"] is False
    assert value["prepare_spot_input"] is None
    assert value["solver_root"] is None


def heads_up_nulls(value):
    null_root(value)
    for field in ("oop_position", "ip_position", "effective_stack_preflop_bb", "effective_stack_postflop_bb"):
        assert value[field] is None


def minimal_summary(pot, award, winner="Hero", rake="$0"):
    return f"{winner} collected {award} from pot\n*** SUMMARY ***\nTotal pot {pot} | Rake {rake}\n"


def check_accounts(mcp):
    observed = parse(mcp, "\ufeff" + BASE.replace("\n", "\r\n"))
    assert observed["accounting_status"] == "MATCH"
    assert observed["hero_position"] == "BTN"
    assert (observed["oop_position"], observed["ip_position"]) == ("BB", "BTN")
    assert observed["flop_player_count"] == 2
    assert observed["effective_stack_preflop_bb"] == 86
    assert observed["effective_stack_postflop_bb"] == 84
    assert observed["solver_root"]["dead_blinds_cents"] == 5
    assert observed["solver_root"]["starting_pot_chips"] == 450
    assert [s["starting_pot_cents"] for s in observed["street_snapshots"]] == [45, 105, 105]
    assert observed["pot_reconciliation"]["computed_total"] == "3.05"
    assert observed["observed_fees"] == {"rake":"0.10","jackpot":"0.02","bingo":"0.01","fortune":"0.00","tax":"0.02"}
    hint = next(row for row in observed["sizing_hints"] if row["kind"] == "raise")
    assert (hint["raise_to_cents"], hint["paid_delta_cents"], hint["raise_increment_cents"]) == (100, 100, 50)
    assert hint["sizing_hint"]["raise_to_multiple"] == 2
    assert hint["sizing_hint"]["raise_increment_pct_pot_after_call"] == 100 * 50 / 205
    assert observed["prepare_spot_input"] is None and not observed["ready_to_prepare"]
    assert "RANGE_SET_NOT_SELECTED" in reasons(observed)
    assert observed["pot_reconciliation"]["awards_total"] == "2.90"
    assert observed["pot_awards"] == [{"player":"Hero","award_cents":290}]
    chop = BASE.replace("Hero collected $2.9 from pot", "Hero collected $1.45 from pot\nbb11 collected $1.45 from pot")
    chop = chop.replace("collected ($2.9)", "collected ($1.45)")
    assert len(parse(mcp, chop)["pot_awards"]) == 2

    cash_drop = BASE.replace("sb66: posts", "Cash Drop to Pot : total $0.7   \nsb66: posts")
    cash_drop = cash_drop.replace("$3.05", "$3.75").replace("$2.9", "$3.6")
    cash = parse(mcp, cash_drop, range_set="100bb", allow_shorthanded_6max_proxy=True)
    assert cash["cash_drop_cents"] == 70 and cash["accounting_status"] == "MATCH"
    assert [s["starting_pot_cents"] for s in cash["street_snapshots"]] == [115,175,175]
    assert cash["solver_root"]["status"] == "diagnostic_only"
    assert "CASH_DROP_CHART_UNSUPPORTED" in reasons(cash)
    assert cash["prepare_spot_input"] is None
    duplicate = cash_drop.replace("sb66: posts", "Cash Drop to Pot: total $0.7\nsb66: posts")
    assert parse(mcp, duplicate)["accounting_status"] == "UNVERIFIED"
    misplaced = BASE.replace("Dealt to bb11", "Cash Drop to Pot: total $0.7\nDealt to bb11")
    assert parse(mcp, misplaced)["cash_drop_cents"] is None

    ev = BASE.replace("*** SUMMARY", "bb11: EV Cashout ($1.05)\n*** SUMMARY")
    cashout = parse(mcp, ev)
    assert cashout["accounting_status"] == "UNVERIFIED"
    assert cashout["cashouts"][0]["reported_amounts_cents"] == [105]
    assert cashout["pot_reconciliation"]["computed_total"] == "3.05"
    assert "EV_CASHOUT_UNSUPPORTED" in reasons(cashout)
    assert not cashout["ready_to_prepare"] and cashout["prepare_spot_input"] is None
    external = BASE.replace("Board [3d Jc 5h 7s Td]", "Jackpot payout $5\nBoard [3d Jc 5h 7s Td]")
    result = parse(mcp, external)
    assert result["external_payouts"][0]["reported_amounts_cents"] == [500]
    assert "EXTERNAL_PAYOUT_UNVERIFIED" in reasons(result)
    assert result["pot_reconciliation"]["computed_total"] == "3.05"
    assert result["pot_reconciliation"]["awards_total"] == "2.90"
    assert result["accounting_status"] == "UNVERIFIED"

    no_deduction = BASE.replace(" | Fortune $0", "")
    assert parse(mcp, no_deduction)["observed_fees"]["fortune"] is None


def check_eligibility(mcp):
    no_flop = BASE.split("bb11: calls $0.1")[0] + "bb11: folds\nUncalled bet ($0.1) returned to Hero\n"
    no_flop += minimal_summary("$0.25", "$0.25")
    before_flop = parse(mcp, no_flop)
    heads_up_nulls(before_flop)
    assert before_flop["flop_player_count"] == 0 and before_flop["accounting_status"] == "MATCH"
    assert "NO_FLOP" in reasons(before_flop)

    jam = BASE.replace("utg22 ($13", "utg22 ($0.2").replace("utg22: folds", "utg22: raises $0.1 to $0.2 and is all-in")
    jam = jam.replace("Hero: raises $0.1 to $0.2", "Hero: calls $0.2")
    jam = jam.split("bb11: checks", 1)[0] + """bb11: checks
Hero: bets $0.3
bb11: folds
Uncalled bet ($0.3) returned to Hero
*** TURN *** [3d Jc 5h] [7s]
*** RIVER *** [3d Jc 5h 7s] [Td]
"""
    three = parse(mcp, jam + minimal_summary("$0.65", "$0.65"))
    heads_up_nulls(three)
    assert three["flop_player_count"] == 3 and three["accounting_status"] == "MATCH"
    assert "MULTIWAY_FLOP_UNSUPPORTED" in reasons(three) and three["refund_total_cents"] == 30
    assert [len(s["players"]) for s in three["street_snapshots"]] == [3, 2, 2]
    side = jam.replace("bb11: folds\nUncalled bet ($0.3) returned to Hero", "bb11: calls $0.3")
    side = side.replace("*** TURN *** [3d Jc 5h] [7s]", "*** TURN *** [3d Jc 5h] [7s]\nbb11: checks\nHero: checks")
    side += """bb11: checks
Hero: checks
utg22 collected $0.65 from main pot
Hero collected $0.6 from side pot-1
*** SUMMARY ***
Total pot $1.25 | Rake $0
"""
    report = parse(mcp, side, range_set="100bb")
    assert report["accounting_status"] == "MATCH"
    assert {"MULTIWAY_FLOP_UNSUPPORTED", "SIDE_POT_UNSUPPORTED"} <= reasons(report)
    heads_up_nulls(report)

    cash_three = jam.replace("sb66: posts", "Cash Drop to Pot : total $0.7\nsb66: posts")
    both_blocked = parse(mcp, cash_three + minimal_summary("$1.35", "$1.35"), range_set="100bb")
    assert {"CASH_DROP_CHART_UNSUPPORTED", "MULTIWAY_FLOP_UNSUPPORTED"} <= reasons(both_blocked)
    heads_up_nulls(both_blocked)

    hu = jam.replace("Hero: calls $0.2", "Hero: folds").split("bb11: checks", 1)[0]
    hu += "*** TURN *** [3d Jc 5h] [7s]\n*** RIVER *** [3d Jc 5h 7s] [Td]\n"
    all_in = parse(mcp, hu + minimal_summary("$0.45", "$0.45", winner="utg22"))
    null_root(all_in)
    assert all_in["flop_player_count"] == 2 and all_in["effective_stack_postflop_bb"] == 0
    assert all_in["effective_stack_preflop_bb"] == 2 and "PREFLOP_ALLIN_UNSUPPORTED" in reasons(all_in)

    smaller = BASE
    for participant, expected in [("utg22", 5), ("hj33", 4), ("co44", 3)]:
        smaller = "\n".join(line for line in smaller.splitlines() if participant not in line)
        view = parse(mcp, smaller, range_set="100bb")
        assert view["active_player_count"] == expected
        assert "SHORT_HANDED_PROXY_OPT_IN_REQUIRED" in reasons(view)
        proxy = parse(mcp, smaller, range_set="100bb", allow_shorthanded_6max_proxy=True)
        assert "SHORT_HANDED_PROXY_OPT_IN_REQUIRED" not in reasons(proxy)
    inactive = BASE.replace("($13 in chips)", "($13 in chips) sitting out").replace("utg22: folds\n", "")
    assert parse(mcp, inactive)["active_player_count"] == 5


def check_runouts_and_sizing(mcp):
    prefix = BASE.split("*** TURN ***", 1)[0]
    prefix = prefix.replace("Hero: bets $0.3", "Hero: bets $8.4 and is all-in").replace("bb11: calls $0.3", "bb11: calls $8.4")
    twice = prefix + """*** FIRST TURN *** [3d Jc 5h] [7s]
*** FIRST RIVER *** [3d Jc 5h 7s] [Td]
*** SECOND TURN *** [3d Jc 5h] [6s]
*** SECOND RIVER *** [3d Jc 5h 6s] [Ad]
Hero collected $8.62 from pot (first board)
bb11 collected $8.63 from pot (second board)
*** SUMMARY ***
Total pot $17.25 | Rake $0
First Board [3d Jc 5h 7s Td]
Second Board [3d Jc 5h 6s Ad]
"""
    result = parse(mcp, twice, range_set="100bb")
    assert result["accounting_status"] == "MATCH"
    assert result["shared_board_prefix"] == ["3d", "Jc", "5h"]
    assert [run["board"][-2:] for run in result["runouts"]] == [["7s", "Td"], ["6s", "Ad"]]
    assert [run["pot_awards"][0]["award_cents"] for run in result["runouts"]] == [862, 863]
    assert "RIT_UNSUPPORTED" in reasons(result)
    assert not result["ready_to_prepare"] and result["prepare_spot_input"] is None

    two_handed = "\n".join(line for line in BASE.splitlines() if not any(
        other in line for other in ("utg22", "hj33", "co44", "sb66")))
    two_handed = two_handed.replace("bb11: posts", "Hero: posts small blind $0.05\nbb11: posts", 1)
    two_handed = two_handed.replace("$3.05", "$3").replace("$2.9", "$2.85")
    result = parse(mcp, two_handed, range_set="100bb", allow_shorthanded_6max_proxy=True)
    assert result["active_player_count"] == 2 and result["hero_position"] == "BTN/SB"
    assert "SHORT_HANDED_TABLE_UNSUPPORTED" in reasons(result)
    assert result["accounting_status"] == "MATCH" and not result["ready_to_prepare"]

    jam = BASE.replace("$21.3 in chips", "$2.2 in chips")
    jam = jam.replace("Hero: raises $0.5 to $1", "Hero: raises $7.6 to $8.1 and is all-in")
    jam = jam.replace("bb11: calls $0.5", "bb11: calls $1.2 and is all-in\nUncalled bet ($6.4) returned to Hero")
    jam = jam.replace("$3.05", "$4.45").replace("$2.9", "$4.3")
    result = parse(mcp, jam)
    hint = next(row for row in result["sizing_hints"] if row["kind"] == "raise")
    assert (hint["announced_amount_cents"], hint["effective_amount_cents"], hint["paid_delta_cents"]) == (810, 170, 810)
    assert result["refund_total_cents"] == 640 and result["accounting_status"] == "MATCH"


def check_failures(mcp):
    parse(mcp, BASE + BASE, "MULTIPLE_HANDS")
    parse(mcp, BASE.split("*** SUMMARY")[0], "INCOMPLETE_HAND")
    parse(mcp, BASE.replace("$0.05/$0.1", "€0.05/€0.1", 1), "UNRECOGNIZED_MONETARY_EVENT")
    parse(mcp, BASE.replace("$21.3", "$21.300", 1), "UNRECOGNIZED_MONETARY_EVENT")
    parse(mcp, BASE.replace("bets $0.3", "bets $0.3x"), "UNRECOGNIZED_MONETARY_EVENT")
    parse(mcp, BASE.replace("Jc 5h", "Jc 3d", 1), "INVALID_HH")
    parse(mcp, BASE.replace("Jc 5h", "Jc 3x", 1), "INVALID_HH")
    parse(mcp, BASE.replace("bb11: calls $0.1", "bb11: checks"), "INVALID_ACTION")
    parse(mcp, BASE.replace("raises $0.1 to $0.2", "raises $0.2 to $0.2"), "INVALID_ACTION")
    parse(mcp, BASE.replace("bets $0.3", "bets $99"), "INVALID_ACTION")
    parse(mcp, BASE.replace("Seat #5 is the button", "Seat #4 is the button"), "POSITION_MAPPING_UNCERTAIN")
    mismatch = parse(mcp, BASE.replace("Total pot $3.05", "Total pot $3.06"), "MONEY_ACCOUNTING_MISMATCH")
    assert mismatch["pot_reconciliation"]["difference"] == "-0.01"
    unknown = parse(mcp, BASE.replace("*** SUMMARY", "Promotional deduction $0.01\n*** SUMMARY"))
    assert unknown["accounting_status"] == "UNVERIFIED"
    assert "UNRECOGNIZED_MONETARY_EVENT" in reasons(unknown)
    parse(mcp, BASE + "x"*65536, "INVALID_HH")


def main():
    with TemporaryDirectory(prefix="phase4c-parser-") as root:
        with McpClient(EXE, dict(os.environ, LOCALAPPDATA=root)) as mcp:
            schemas = {tool["name"]: tool for tool in mcp.send("tools/list")["tools"]}
            assert set(schemas) == {"parse_hand_history", "list_ranges", "prepare_spot", "solve_spot",
                                    "query_solution", "manage_solutions"}
            schema = schemas["parse_hand_history"]
            assert schema["inputSchema"]["required"] == ["hand_history"]
            check_accounts(mcp)
            check_eligibility(mcp)
            check_runouts_and_sizing(mcp)
            check_failures(mcp)
        assert not list(Path(root).iterdir()), "Parsing created persistent state"
    print("PASS: synthetic Natural8 ledger, eligibility, input validation and pure parse")


if __name__ == "__main__":
    main()
