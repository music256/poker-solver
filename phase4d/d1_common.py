"""Independent NLHE enumeration and D1 evidence primitives (stdlib only)."""
from collections import Counter
from decimal import Decimal
from fractions import Fraction
from functools import lru_cache
from hashlib import sha256
from itertools import combinations
import json
from pathlib import Path

HERE = Path(__file__).resolve().parent
RANKS = "23456789TJQKA"
SUITS = "cdhs"
DECK = tuple(r + s for r in RANKS for s in SUITS)
TOOLS = {"list_ranges", "prepare_spot", "parse_hand_history", "solve_spot", "query_solution", "manage_solutions"}


def load_json(path):
    return json.loads(Path(path).read_text(encoding="utf-8-sig"))


def hash_json(value):
    return sha256(json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False).encode()).hexdigest()


def file_hash(path):
    with Path(path).open("rb") as file:
        return sha256(file.read()).hexdigest()


def save_json(path, value):
    Path(path).write_text(json.dumps(value, indent=2, allow_nan=False) + "\n", encoding="utf-8")


def holding(text):
    if len(text) != 4 or text[:2] not in DECK or text[2:] not in DECK or text[:2] == text[2:]:
        raise ValueError(f"Invalid physical combo: {text}")
    return tuple(sorted((text[:2], text[2:]), key=DECK.index, reverse=True))


def hand_class(cards):
    a, b = cards
    if a[0] == b[0]:
        return a[0] + b[0]
    return a[0] + b[0] + ("s" if a[1] == b[1] else "o")


@lru_cache
def class_combos(label):
    return tuple(cards for cards in combinations(reversed(DECK), 2) if hand_class(cards) == label)


def expand(range_text, board=()):
    result = {}
    seen = set()
    for token in range_text.split(","):
        label, _, weight = token.strip().partition(":")
        value = Decimal(weight or "1")
        if not value.is_finite() or not 0 <= value <= 1:
            raise ValueError("Range weights must be finite and in [0,1]")
        combos = (holding(label),) if len(label) == 4 else class_combos(label)
        if not combos:
            raise ValueError(f"Invalid hand class: {label}")
        for cards in combos:
            if cards in seen:
                raise ValueError("Overlapping range tokens")
            seen.add(cards)
            if value and not set(cards).intersection(board):
                result["".join(cards)] = str(value.normalize())
    return dict(sorted(result.items()))


def chips(bb):
    value = Decimal(str(bb)) * 100
    if not value.is_finite() or value != value.to_integral_value():
        raise ValueError("Amount must resolve to integer chips")
    return int(value)


def canonical_board(cards):
    return sorted(cards[:3]) + list(cards[3:])


def lock(book, case):
    i = case["input"]
    return {
        "engine_revision": book["engine_revision"],
        "chips_per_bb": book["chips_per_bb"],
        "street": i["street"],
        "board": canonical_board(i["board"]),
        "ranges": {side: expand(text, i["board"]) for side, text in i["ranges"].items()},
        "pot_chips": chips(i["starting_pot_bb"]),
        "stack_chips": chips(i["effective_stack_bb"]),
        "rake_rate": i["rake"]["rate"],
        "rake_cap_chips": chips(i["rake"]["cap_bb"]),
        "fee_model": book["fee_model"],
        "tree": i["tree"],
        "donk_policy": book["donk_policy"],
        "precision": "int16" if i["settings"]["compression"] else "float32",
        "requested_iterations": i["settings"]["max_iterations"],
        "time_limit_s": i["settings"]["time_limit_s"],
        "target_pct_pot": i["settings"]["target_pct_pot"],
        "threads": case["threads"],
        "exploitability": book["exploitability"],
        "ev_baseline": book["ev_baseline"],
        "sample_paths": case["samples"],
    }


def rank_five(cards):
    ranks = [RANKS.index(card[0]) + 2 for card in cards]
    by_count = sorted(((count, rank) for rank, count in Counter(ranks).items()), reverse=True)
    unique = sorted(set(ranks), reverse=True)
    straight = 5 if unique == [14, 5, 4, 3, 2] else 0
    if len(unique) == 5 and unique[0] - unique[-1] == 4:
        straight = unique[0]
    flush = len({card[1] for card in cards}) == 1
    groups = [count for count, _ in by_count]
    ordered = tuple(rank for _, rank in by_count)
    if straight and flush:
        return (8, straight)
    if groups[0] == 4:
        return (7, *ordered)
    if groups == [3, 2]:
        return (6, *ordered)
    if flush:
        return (5, *unique)
    if straight:
        return (4, straight)
    if groups[0] == 3:
        return (3, *ordered)
    if groups[:2] == [2, 2]:
        return (2, *ordered)
    return (1 if groups[0] == 2 else 0, *ordered)


@lru_cache(maxsize=20000)
def showdown(cards):
    return max(rank_five(five) for five in combinations(cards, 5))


def outcomes(hero, opponent, board):
    """Return exact normalized W/L/T weights. Each opponent's legal runouts are uniform."""
    hero = holding(hero)
    if set(hero).intersection(board):
        raise ValueError("Hero combo conflicts with board")
    totals = [Fraction(0), Fraction(0), Fraction(0)]
    for combo, weight in opponent.items():
        villain = holding(combo)
        dead = set(hero + villain + tuple(board))
        if len(dead) != len(board) + 4:
            continue
        counts = [0, 0, 0]
        for runout in combinations((card for card in DECK if card not in dead), 5 - len(board)):
            a = showdown(hero + tuple(board) + runout)
            b = showdown(villain + tuple(board) + runout)
            counts[0 if a > b else 1 if a < b else 2] += 1
        for idx, count in enumerate(counts):
            totals[idx] += Fraction(weight) * Fraction(count, sum(counts))
    normalizer = sum(totals)
    if not normalizer:
        raise ValueError("No compatible opponent support")
    return [p / normalizer for p in totals]


def call_payoffs(pot_before_call, to_call, rake_rate, cap):
    """Pure terminal net payoffs W/L/T in chips, measured relative to fold now."""
    final_pot = pot_before_call + to_call
    rake = min(final_pot * Fraction(str(rake_rate)), cap)
    net_pot = final_pot - rake
    return (net_pot - to_call, -to_call, net_pot / 2 - to_call), rake
