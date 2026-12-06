// SPDX-License-Identifier: AGPL-3.0-or-later
mod ledger;
mod mapping;
mod report;

use ledger::{Ledger, Move, Player};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

const MAX_BYTES: usize = 64 * 1024;
const MAX_LINES: usize = 512;
type Money = i64;
type Fallible<T> = Result<T, Failure>;

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Street {
    Preflop,
    Flop,
    Turn,
    River,
}

impl Street {
    fn from_marker(marker: &str) -> Option<(Self, usize)> {
        match marker {
            "FLOP" => Some((Self::Flop, 3)),
            "TURN" => Some((Self::Turn, 4)),
            "RIVER" => Some((Self::River, 5)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum ErrCode {
    InvalidHh,
    MultipleHands,
    IncompleteHand,
    UnsupportedFormat,
    PositionMappingUncertain,
    InvalidAction,
    UnrecognizedMonetaryEvent,
}

struct Failure {
    code: ErrCode,
    message: &'static str,
    line: Option<usize>,
}

fn failure(code: ErrCode, message: &'static str) -> Failure {
    Failure {
        code,
        message,
        line: None,
    }
}

fn money(token: &str) -> Fallible<Money> {
    let invalid = || {
        failure(
            ErrCode::UnrecognizedMonetaryEvent,
            "Expected an exact USD amount with at most two decimals",
        )
    };
    let text = token.strip_prefix('$').ok_or_else(invalid)?;
    let digits = |v: &str| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit());
    let (whole, fraction) = match text.split_once('.') {
        Some((whole, fraction)) if digits(fraction) && fraction.len() <= 2 => {
            (whole, Some(fraction))
        }
        None => (text, None),
        _ => return Err(invalid()),
    };
    let whole: Money = whole
        .parse()
        .ok()
        .filter(|_| digits(whole))
        .ok_or_else(invalid)?;
    let cents = fraction.map_or(0, |d| {
        d.parse::<Money>().unwrap() * if d.len() == 1 { 10 } else { 1 }
    });
    whole
        .checked_mul(100)
        .and_then(|n| n.checked_add(cents))
        .filter(|&n| n <= 1_000_000_000_000)
        .ok_or_else(invalid)
}

fn dollars(cents: Money) -> String {
    format!(
        "{}{}.{:02}",
        if cents < 0 { "-" } else { "" },
        cents.abs() / 100,
        cents.abs() % 100
    )
}

fn bb(cents: Money, blind: Money) -> f64 {
    cents as f64 / blind as f64
}

fn engine_chips(cents: Money, blind: Money) -> Option<Money> {
    let numerator = cents * 100;
    let chips = numerator / blind;
    (numerator % blind == 0 && (1..=100_000_000).contains(&chips)).then_some(chips)
}

struct Patterns {
    header: Regex,
    table: Regex,
    seat: Regex,
    refund: Regex,
    collect: Regex,
    award: Regex,
}

fn patterns() -> &'static Patterns {
    static PATTERNS: OnceLock<Patterns> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        let re = |s| Regex::new(s).expect("Hand history grammar");
        Patterns {
            header: re(r"^Poker Hand #(RC[0-9]+): Hold'em No Limit \((\S+)/(\S+)\) - .+$"),
            table: re(r"^Table 'RushAndCash[^']*' 6-max Seat #([1-6]) is the button$"),
            seat: re(r"^Seat ([1-6]): (.+?) \((\S+) in chips\)(?: \(?(?:is )?(sitting out)\)?)?$"),
            refund: re(r"^Uncalled bet \((\S+)\) returned to (.+)$"),
            collect: re(r"^(.+) collected (\S+) from ((?:main |side )?pot(?:-[0-9]+)?)(?: \((first|second) board\))?$"),
            award: re(r"(?:^|\s)(?:collected|won) \((\S+)\)"),
        }
    })
}

fn cards(text: &str) -> Fallible<(Vec<String>, &str)> {
    let invalid = || failure(ErrCode::InvalidHh, "Invalid bracketed cards");
    let (group, tail) = text
        .trim()
        .strip_prefix('[')
        .and_then(|s| s.split_once(']'))
        .ok_or_else(invalid)?;
    let cards: Vec<_> = group.split_whitespace().map(str::to_owned).collect();
    if cards.is_empty()
        || cards
            .iter()
            .any(|card| !postflop_solver::card_from_str(card).is_ok_and(|id| id < 52))
    {
        return Err(invalid());
    }
    Ok((cards, tail.trim()))
}

fn board_cards(text: &str, len: usize) -> Fallible<Vec<String>> {
    let (mut prior, tail) = cards(text)?;
    let valid = if len == 3 {
        prior.len() == 3 && tail.is_empty()
    } else {
        let (community, tail) = cards(tail)?;
        let valid = prior.len() == len - 1 && community.len() == 1 && tail.is_empty();
        prior.extend(community);
        valid
    };
    if !valid {
        return Err(failure(
            ErrCode::InvalidHh,
            "Incorrect number of board cards",
        ));
    }
    Ok(prior)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    hand_history: String,
    range_set: Option<String>,
    #[serde(default)]
    allow_shorthanded_6max_proxy: bool,
}

#[derive(Default)]
struct Summary {
    total: Option<Money>,
    fees: BTreeMap<&'static str, Money>,
    awards: BTreeMap<usize, Money>,
    occupied: BTreeSet<usize>,
    board: Option<Vec<String>>,
}

#[derive(Default)]
struct Settlement {
    awards: BTreeMap<usize, Money>,
    reported: Summary,
    cashouts: Vec<Value>,
    external_payouts: Vec<Value>,
    runouts: BTreeMap<u8, Vec<String>>,
    runout_awards: BTreeMap<u8, BTreeMap<usize, Money>>,
    shared_prefix: Option<Vec<String>>,
    current_run: Option<u8>,
}

struct Hand {
    id: String,
    ledger: Ledger,
    hole_cards: bool,
    summary: bool,
    showdown: bool,
    award_started: bool,
    hero: Option<usize>,
    settlement: Settlement,
    reasons: BTreeSet<&'static str>,
    warnings: BTreeSet<&'static str>,
    unverified_money: bool,
}

impl Hand {
    fn new(id: String, ledger: Ledger) -> Self {
        Self {
            id,
            ledger,
            hole_cards: false,
            summary: false,
            showdown: false,
            award_started: false,
            hero: None,
            settlement: Settlement::default(),
            reasons: BTreeSet::new(),
            warnings: BTreeSet::new(),
            unverified_money: false,
        }
    }

    fn unknown_money(&mut self, line: usize) {
        self.unverified_money = true;
        self.reasons.insert("UNRECOGNIZED_MONETARY_EVENT");
        self.ledger
            .events
            .push(json!({"kind":"unknown_monetary_event","line":line,"street":self.ledger.street}));
    }

    fn check_cards(&self, board: &[String]) -> Fallible<()> {
        let mut seen = BTreeSet::new();
        let cards = board
            .iter()
            .chain(self.ledger.players.iter().flat_map(|p| p.cards.iter()));
        if cards.into_iter().any(|card| !seen.insert(card)) {
            return Err(failure(
                ErrCode::InvalidHh,
                "Duplicate card on a runout or in known holes",
            ));
        }
        Ok(())
    }

    fn known_cards(&mut self, actor: usize, mut cards: Vec<String>) -> Fallible<()> {
        let p = &mut self.ledger.players[actor];
        cards.sort_unstable();
        if !p.active || cards.len() != 2 || (!p.cards.is_empty() && p.cards != cards) {
            return Err(failure(
                ErrCode::InvalidHh,
                "Inconsistent hole cards or player seat",
            ));
        }
        p.cards = cards;
        self.check_cards(&self.ledger.board)?;
        for board in self.settlement.runouts.values() {
            self.check_cards(board)?;
        }
        Ok(())
    }

    fn read_summary(&mut self, line: &str, number: usize) -> Fallible<()> {
        let invalid = || failure(ErrCode::InvalidHh, "Inconsistent SUMMARY record");
        if let Some(fields) = line.strip_prefix("Total pot ") {
            if self.settlement.reported.total.is_some() {
                return Err(invalid());
            }
            let mut fields = fields.split('|').map(str::trim);
            self.settlement.reported.total = Some(money(fields.next().unwrap_or_default())?);
            for field in fields {
                let fee = match field.split_once(' ') {
                    Some(("Rake", amount)) => ("rake", amount),
                    Some(("Jackpot", amount)) => ("jackpot", amount),
                    Some(("Bingo", amount)) => ("bingo", amount),
                    Some(("Fortune", amount)) => ("fortune", amount),
                    Some(("Tax", amount)) => ("tax", amount),
                    _ => {
                        self.unknown_money(number);
                        continue;
                    }
                };
                if self
                    .settlement
                    .reported
                    .fees
                    .insert(fee.0, money(fee.1.trim())?)
                    .is_some()
                {
                    return Err(invalid());
                }
            }
        } else if let Some(rest) = line.strip_prefix("Board ") {
            let (board, tail) = cards(rest)?;
            if !tail.is_empty()
                || (board != self.ledger.board
                    && !self
                        .settlement
                        .runouts
                        .values()
                        .any(|runout| *runout == board))
                || self.settlement.reported.board.is_some()
            {
                return Err(invalid());
            }
            self.settlement.reported.board = Some(board);
        } else if let Some(rest) = line.strip_prefix("Seat ") {
            let (seat, record) = rest.split_once(": ").ok_or_else(invalid)?;
            let actor = self
                .ledger
                .players
                .iter()
                .position(|p| seat.parse::<u8>().ok() == Some(p.seat))
                .ok_or_else(invalid)?;
            if !record
                .strip_prefix(&self.ledger.players[actor].id)
                .is_some_and(|tail| tail.starts_with(' '))
                || !self.settlement.reported.occupied.insert(actor)
            {
                return Err(invalid());
            }
            if let Some((_, known)) = record.split_once(" showed ") {
                self.known_cards(actor, cards(known)?.0)?;
            }
            if let Some(capture) = patterns().award.captures(record) {
                self.settlement
                    .reported
                    .awards
                    .insert(actor, money(&capture[1])?);
            } else if record.contains('$') {
                self.unknown_money(number);
            }
        } else if let Some((label @ ("First" | "Second"), tail)) = line.split_once(" Board ") {
            let run = if label == "First" { 1 } else { 2 };
            self.mark_runouts();
            let (board, tail) = cards(tail)?;
            if !tail.is_empty() || !(3..=5).contains(&board.len()) {
                return Err(invalid());
            }
            self.check_cards(&board)?;
            if let Some(expected) = self.settlement.runouts.get(&run) {
                if expected != &board {
                    return Err(invalid());
                }
            } else {
                let shared = self.settlement.shared_prefix.as_deref().unwrap_or_default();
                if !board.starts_with(shared) {
                    return Err(invalid());
                }
                self.settlement.runouts.insert(run, board);
            }
        } else if line.contains('$') {
            self.unknown_money(number);
        } else {
            self.reasons.insert("UNSUPPORTED_FORMAT");
        }
        Ok(())
    }

    fn mark_runouts(&mut self) {
        if self.settlement.shared_prefix.is_none() {
            self.settlement.shared_prefix = Some(self.ledger.board.clone());
        }
        self.warnings.insert("RIT_PRESENT");
        self.reasons.insert("RIT_UNSUPPORTED");
    }

    fn marker(&mut self, marker: &str, tail: &str) -> Fallible<()> {
        if marker == "HOLE CARDS" && !self.hole_cards && tail.is_empty() {
            self.hole_cards = true;
            if !self.ledger.position_players() {
                return Err(failure(
                    ErrCode::PositionMappingUncertain,
                    "Active seats, button and blinds do not agree",
                ));
            }
            return Ok(());
        }
        if !self.hole_cards {
            return Err(failure(
                ErrCode::IncompleteHand,
                "Missing HOLE CARDS separator",
            ));
        }
        if matches!(marker, "SHOWDOWN" | "SUMMARY") && tail.is_empty() {
            if !self.ledger.decisions_complete() {
                return Err(failure(
                    ErrCode::IncompleteHand,
                    "Hand ended with outstanding betting decisions",
                ));
            }
            if marker == "SUMMARY" {
                self.summary = true;
            } else if self.showdown {
                return Err(failure(ErrCode::InvalidHh, "Duplicate showdown"));
            } else {
                self.showdown = true;
            }
            return Ok(());
        }
        let (run, marker) = if let Some(s) = marker
            .strip_prefix("FIRST ")
            .or_else(|| marker.strip_suffix(" 1"))
        {
            (Some(1), s)
        } else if let Some(s) = marker
            .strip_prefix("SECOND ")
            .or_else(|| marker.strip_suffix(" 2"))
        {
            (Some(2), s)
        } else {
            (None, marker)
        };
        if let Some((street, length)) = Street::from_marker(marker) {
            let board = board_cards(tail, length)?;
            self.check_cards(&board)?;
            if let Some(run) = run {
                self.mark_runouts();
                if !self.ledger.decisions_complete() {
                    return Err(failure(
                        ErrCode::InvalidAction,
                        "Ran a board while betting was open",
                    ));
                }
                let previous = self
                    .settlement
                    .runouts
                    .get(&run)
                    .map(Vec::as_slice)
                    .or(self.settlement.shared_prefix.as_deref())
                    .unwrap_or_default();
                check_transition(previous, &board)?;
                if self.ledger.street == Street::Preflop && street == Street::Flop {
                    self.ledger.begin_street(street, board.clone())?;
                }
                self.settlement.current_run = Some(run);
                self.settlement.runouts.insert(run, board);
            } else {
                if self.showdown || self.award_started || self.settlement.current_run.is_some() {
                    return Err(failure(
                        ErrCode::InvalidAction,
                        "Unexpected street after showdown, awards or runout",
                    ));
                }
                check_transition(&self.ledger.board, &board)?;
                self.ledger.begin_street(street, board)?;
            }
        } else if marker == "SHOWDOWN" && run.is_some() {
            self.mark_runouts();
            self.settlement.current_run = run;
        } else {
            self.reasons.insert("UNSUPPORTED_FORMAT");
        }
        Ok(())
    }

    fn settlement_event(&mut self, line: &str, number: usize) -> Fallible<bool> {
        let line = line
            .split_once(": ")
            .filter(|(id, _)| self.ledger.players.iter().any(|p| p.id == *id))
            .map_or(line, |(_, details)| details);
        let lower = line.to_ascii_lowercase();
        let kind = if lower.contains("ev cashout")
            || lower.contains("ev cash out")
            || lower.contains("cashes out")
        {
            "ev_cashout"
        } else if lower.contains("jackpot payout") {
            "jackpot_payout"
        } else if lower.contains("bingo payout") {
            "bingo_payout"
        } else if lower.contains("fortune payout") {
            "fortune_payout"
        } else {
            return Ok(false);
        };
        let amounts: Vec<_> = line
            .split_whitespace()
            .map(|word| word.trim_matches(['(', ')', ',', ';']))
            .filter(|word| word.starts_with('$'))
            .map(money)
            .collect::<Fallible<_>>()?;
        self.unverified_money = true;
        let event = json!({"kind":kind,"line":number,"reported_amounts_cents":amounts});
        if kind == "ev_cashout" {
            self.warnings.insert("EV_CASHOUT_PRESENT");
            self.reasons.insert("EV_CASHOUT_UNSUPPORTED");
            self.settlement.cashouts.push(event);
        } else {
            self.reasons.insert("EXTERNAL_PAYOUT_UNVERIFIED");
            self.settlement.external_payouts.push(event);
        }
        Ok(true)
    }

    fn line(&mut self, line: &str, number: usize) -> Fallible<()> {
        if self.settlement_event(line, number)? {
            return Ok(());
        }
        if self.summary {
            return self.read_summary(line, number);
        }
        if let Some(rest) = line.strip_prefix("*** ") {
            let (marker, tail) = rest
                .split_once(" ***")
                .ok_or_else(|| failure(ErrCode::InvalidHh, "Malformed street marker"))?;
            return self.marker(marker, tail.trim());
        }
        if let Some(seat) = patterns().seat.captures(line) {
            let seat_no = seat[1].parse().unwrap();
            let active = seat.get(4).is_none();
            let stack = money(&seat[3])?;
            if self.hole_cards
                || self.ledger.sb_player.is_some()
                || self.ledger.drop.is_some()
                || self
                    .ledger
                    .players
                    .iter()
                    .any(|p| p.seat == seat_no || p.id == seat[2])
                || (active && stack == 0)
                || seat[2].len() > 128
            {
                return Err(failure(ErrCode::InvalidHh, "Duplicate or invalid seat"));
            }
            self.ledger
                .players
                .push(Player::new(seat_no, seat[2].to_owned(), stack, active));
            return Ok(());
        }
        if let Some(tail) = line.strip_prefix("Cash Drop to Pot") {
            self.warnings.insert("CASH_DROP_PRESENT");
            self.reasons.insert("CASH_DROP_CHART_UNSUPPORTED");
            let amount = tail
                .trim_start()
                .strip_prefix(':')
                .and_then(|s| s.trim_start().strip_prefix("total "))
                .and_then(|s| money(s.trim()).ok());
            if let Some(amount) = amount.filter(|&a| {
                a > 0
                    && self.ledger.players.len() >= 2
                    && !self.hole_cards
                    && self.ledger.sb_player.is_none()
                    && self.ledger.pot == 0
            }) {
                self.ledger.drop = Some(amount);
                self.ledger.pot += amount;
                self.ledger.events.push(
                    json!({"street":"preflop", "kind":"cash_drop", "amount_cents":amount,
                    "timing":"before_blinds", "pot_before_cents":0, "pot_after_cents":amount}),
                );
            } else {
                self.unknown_money(number);
            }
            return Ok(());
        }
        let lower = line.to_ascii_lowercase();
        if lower.contains("run it twice") || lower.contains("ran it twice") {
            self.mark_runouts();
            if line.contains('$') {
                self.unknown_money(number);
            }
            return Ok(());
        }
        if let Some(tail) = line.strip_prefix("Dealt to ") {
            if !self.hole_cards
                || self.ledger.street != Street::Preflop
                || !self.ledger.preflop.is_empty()
            {
                return Err(failure(
                    ErrCode::InvalidHh,
                    "Dealt cards appeared outside the start of preflop",
                ));
            }
            let Some((id, rest)) = tail.rsplit_once(" [") else {
                self.ledger.player(tail.trim())?;
                return Ok(());
            };
            let actor = self.ledger.player(id.trim())?;
            let bracketed = format!("[{rest}");
            let (known, tail) = cards(&bracketed)?;
            if !tail.is_empty() || self.hero.is_some_and(|previous| previous != actor) {
                return Err(failure(ErrCode::InvalidHh, "Ambiguous dealt cards"));
            }
            self.hero = Some(actor);
            return self.known_cards(actor, known);
        }
        if let Some(refund) = patterns().refund.captures(line) {
            if !self.hole_cards || self.award_started {
                return Err(failure(
                    ErrCode::InvalidAction,
                    "Refund appeared outside the betting ledger",
                ));
            }
            return self
                .ledger
                .refund(self.ledger.player(&refund[2])?, money(&refund[1])?);
        }
        if let Some(award) = patterns().collect.captures(line) {
            let actor = self.ledger.player(&award[1])?;
            if self.ledger.players[actor].folded
                || !self.ledger.players[actor].active
                || !self.hole_cards
                || !self.ledger.decisions_complete()
            {
                return Err(failure(
                    ErrCode::InvalidAction,
                    "Pot awarded to an ineligible seat or before betting finished",
                ));
            }
            let amount = money(&award[2])?;
            if amount == 0 {
                return Err(failure(ErrCode::InvalidAction, "Pot award is zero"));
            }
            self.award_started = true;
            *self.settlement.awards.entry(actor).or_default() += amount;
            let run = award
                .get(4)
                .map(|s| if s.as_str() == "first" { 1 } else { 2 })
                .or(self.settlement.current_run);
            if let Some(run) = run {
                *self
                    .settlement
                    .runout_awards
                    .entry(run)
                    .or_default()
                    .entry(actor)
                    .or_default() += amount;
            }
            if award[3].starts_with("side ") {
                self.reasons.insert("SIDE_POT_UNSUPPORTED");
            }
            return Ok(());
        }
        let actor = self
            .ledger
            .players
            .iter()
            .filter_map(|p| {
                line.strip_prefix(&p.id)
                    .and_then(|tail| tail.strip_prefix(": "))
                    .map(|action| (p.id.clone(), action))
            })
            .max_by_key(|(id, _)| id.len());
        if let Some((id, action)) = actor {
            if self.player_line(&id, action, number)? {
                return Ok(());
            }
        }
        if line.contains('$')
            || lower.contains("cash drop")
            || lower.contains("uncalled bet")
            || lower.contains("collected")
        {
            self.unknown_money(number);
        } else {
            self.reasons.insert("UNSUPPORTED_FORMAT");
        }
        Ok(())
    }

    fn player_line(&mut self, id: &str, raw: &str, number: usize) -> Fallible<bool> {
        let (action, all_in) = raw
            .strip_suffix(" and is all-in")
            .map_or((raw, false), |a| (a, true));
        if let Some((label, amount)) = [
            ("posts small blind ", "small_blind"),
            ("posts big blind ", "big_blind"),
            ("posts dead blind ", "dead_blind"),
        ]
        .into_iter()
        .find_map(|(prefix, label)| action.strip_prefix(prefix).map(|amount| (label, amount)))
        {
            if self.hole_cards {
                return Err(failure(
                    ErrCode::InvalidAction,
                    "Blind posted after cards were dealt",
                ));
            }
            if label == "dead_blind" {
                self.reasons.insert("UNSUPPORTED_PREFLOP_LINE");
            }
            self.ledger
                .post(self.ledger.player(id)?, label, money(amount)?)?;
        } else if let Some(known) = action.strip_prefix("shows ") {
            if !self.hole_cards || !self.ledger.decisions_complete() {
                return Err(failure(
                    ErrCode::InvalidAction,
                    "Showdown occurred before a completed betting round",
                ));
            }
            self.known_cards(self.ledger.player(id)?, cards(known)?.0)?;
        } else if matches!(action, "mucks hand" | "doesn't show hand") {
            self.ledger.player(id)?;
        } else if action.starts_with("posts ante") || action.starts_with("posts straddle") {
            self.reasons.insert("UNSUPPORTED_PREFLOP_LINE");
            self.unknown_money(number);
        } else if let Some(kind) = decision(action)? {
            if !self.hole_cards
                || self.showdown
                || self.award_started
                || self.settlement.current_run.is_some()
            {
                return Err(failure(
                    ErrCode::InvalidAction,
                    "Decision appeared outside the betting section",
                ));
            }
            self.ledger.action(self.ledger.player(id)?, kind, all_in)?;
        } else if action == "is sitting out" && !self.hole_cards {
            let actor = self.ledger.player(id)?;
            if self.ledger.players[actor].paid != 0 {
                return Err(failure(
                    ErrCode::PositionMappingUncertain,
                    "Sitting out seat posted a blind",
                ));
            }
            self.ledger.players[actor].active = false;
        } else {
            return Ok(false);
        }
        Ok(true)
    }
}

fn decision(action: &str) -> Fallible<Option<Move>> {
    let kind = match action {
        "checks" => Move::Check,
        "folds" => Move::Fold,
        _ => {
            if let Some(amount) = action.strip_prefix("calls ") {
                Move::Call(money(amount)?)
            } else if let Some(amount) = action.strip_prefix("bets ") {
                Move::Bet(money(amount)?)
            } else if let Some(amounts) = action.strip_prefix("raises ") {
                let (increment, to) = amounts
                    .split_once(" to ")
                    .ok_or_else(|| failure(ErrCode::InvalidAction, "Missing raise-to amount"))?;
                Move::Raise {
                    increment: money(increment)?,
                    to: money(to)?,
                }
            } else {
                return Ok(None);
            }
        }
    };
    Ok(Some(kind))
}

fn check_transition(previous: &[String], current: &[String]) -> Fallible<()> {
    let next = if previous.is_empty() {
        3
    } else {
        previous.len() + 1
    };
    if current.len() != next || !current.starts_with(previous) {
        return Err(failure(
            ErrCode::InvalidHh,
            "Streets or board prefix out of order",
        ));
    }
    Ok(())
}

fn parse(text: &str) -> Fallible<Hand> {
    if text.len() > MAX_BYTES || text.lines().count() > MAX_LINES {
        return Err(failure(
            ErrCode::InvalidHh,
            "Hand history exceeds the input bounds",
        ));
    }
    let mut lines = text
        .trim_start_matches('\u{feff}')
        .lines()
        .enumerate()
        .filter_map(|(index, line)| {
            let line = line.trim();
            (!line.is_empty()).then_some((index + 1, line))
        });
    if lines
        .clone()
        .filter(|(_, line)| line.starts_with("Poker Hand #"))
        .take(2)
        .count()
        > 1
    {
        return Err(failure(
            ErrCode::MultipleHands,
            "Submit exactly one completed hand",
        ));
    }
    let invalid = || {
        failure(
            ErrCode::UnsupportedFormat,
            "Expected an English Rush & Cash 6-max NLHE hand in USD",
        )
    };
    let (_, header) = lines.next().ok_or_else(invalid)?;
    let header = patterns().header.captures(header).ok_or_else(invalid)?;
    let (_, table) = lines.next().ok_or_else(invalid)?;
    let table = patterns().table.captures(table).ok_or_else(invalid)?;
    let sb = money(&header[2])?;
    let bb = money(&header[3])?;
    if sb <= 0 || bb <= sb {
        return Err(invalid());
    }
    let mut hand = Hand::new(
        header[1].to_owned(),
        Ledger::new(sb, bb, table[1].parse().unwrap()),
    );
    for (number, line) in lines {
        hand.line(line, number).map_err(|mut error| {
            error.line = Some(number);
            error
        })?;
    }
    if !hand.summary || (!hand.unverified_money && hand.settlement.reported.total.is_none()) {
        return Err(failure(
            ErrCode::IncompleteHand,
            "Completed hands require SUMMARY and a pot total",
        ));
    }
    if hand
        .ledger
        .players
        .iter()
        .filter(|p| p.active && !p.folded)
        .count()
        >= 2
        && hand.ledger.street != Street::River
        && hand.settlement.runouts.is_empty()
        && !hand.warnings.contains("EV_CASHOUT_PRESENT")
    {
        return Err(failure(
            ErrCode::IncompleteHand,
            "Showdown hand lacks the remaining board cards",
        ));
    }
    Ok(hand)
}

pub(super) use report::{call, tool};
