// SPDX-License-Identifier: AGPL-3.0-or-later
use super::{failure, ErrCode, Fallible, Money, Street};
use serde::Serialize;
use serde_json::{json, Value};

#[derive(Debug, Serialize)]
pub(super) struct Player {
    pub id: String,
    pub seat: u8,
    pub active: bool,
    pub position: Option<&'static str>,
    pub cards: Vec<String>,
    pub starting: Money,
    pub remaining: Money,
    pub live: Money,
    pub paid: Money,
    pub refunded: Money,
    pub folded: bool,
    acted: bool,
}

impl Player {
    pub fn new(seat: u8, id: String, starting: Money, active: bool) -> Self {
        Self {
            id,
            seat,
            active,
            starting,
            remaining: starting,
            live: 0,
            paid: 0,
            refunded: 0,
            cards: Vec::new(),
            position: None,
            folded: false,
            acted: false,
        }
    }

    fn eligible(&self) -> bool {
        self.active && !self.folded
    }
    fn can_act(&self) -> bool {
        self.eligible() && self.remaining > 0
    }

    fn pay(&mut self, amount: Money, live: bool) -> Fallible<()> {
        if amount <= 0 || amount > self.remaining {
            return Err(failure(
                ErrCode::InvalidAction,
                "Payment exceeds the remaining stack or is zero",
            ));
        }
        self.remaining -= amount;
        self.paid += amount;
        if live {
            self.live += amount;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Move {
    Fold,
    Check,
    Call(Money),
    Bet(Money),
    Raise { increment: Money, to: Money },
}

impl Move {
    pub fn name(self) -> &'static str {
        match self {
            Self::Fold => "fold",
            Self::Check => "check",
            Self::Call(_) => "call",
            Self::Bet(_) => "bet",
            Self::Raise { .. } => "raise",
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct PreflopAction {
    pub player: usize,
    pub kind: Move,
    pub all_in: bool,
    pub full_raise: bool,
}

#[derive(Serialize)]
pub(super) struct Snapshot {
    pub street: Street,
    pub board: Vec<String>,
    pub pot_cents: Money,
    pub players: Vec<(usize, Money)>,
}

pub(super) struct Ledger {
    pub players: Vec<Player>,
    pub button: u8,
    pub sb: Money,
    pub bb: Money,
    pub street: Street,
    pub pot: Money,
    pub drop: Option<Money>,
    pub board: Vec<String>,
    pub snapshots: Vec<Snapshot>,
    pub events: Vec<Value>,
    pub preflop: Vec<PreflopAction>,
    pub sb_player: Option<usize>,
    pub bb_player: Option<usize>,
    next_from: u8,
    min_raise: Money,
    had_refund: bool,
}

impl Ledger {
    pub fn new(sb: Money, bb: Money, button: u8) -> Self {
        Self {
            players: Vec::new(),
            sb,
            bb,
            button,
            street: Street::Preflop,
            pot: 0,
            drop: None,
            board: Vec::new(),
            snapshots: Vec::new(),
            events: Vec::new(),
            preflop: Vec::new(),
            sb_player: None,
            bb_player: None,
            next_from: button,
            min_raise: bb,
            had_refund: false,
        }
    }

    pub fn player(&self, id: &str) -> Fallible<usize> {
        self.players
            .iter()
            .position(|player| player.id == id)
            .ok_or_else(|| failure(ErrCode::InvalidAction, "Actor has no occupied seat"))
    }

    pub fn post(&mut self, actor: usize, kind: &str, amount: Money) -> Fallible<()> {
        let p = &mut self.players[actor];
        if !p.active {
            return Err(failure(
                ErrCode::InvalidAction,
                "Inactive seat posted chips",
            ));
        }
        let nominal = match kind {
            "small_blind" if self.sb_player.is_none() && self.bb_player.is_none() => {
                self.sb_player = Some(actor);
                self.sb
            }
            "big_blind"
                if self.sb_player.is_some_and(|sb| sb != actor) && self.bb_player.is_none() =>
            {
                self.bb_player = Some(actor);
                self.bb
            }
            "dead_blind" => amount,
            _ => {
                return Err(failure(
                    ErrCode::InvalidAction,
                    "Unexpected or duplicate blind",
                ))
            }
        };
        if amount != nominal.min(p.remaining) {
            return Err(failure(
                ErrCode::InvalidAction,
                "Blind amount disagrees with stakes and stack",
            ));
        }
        p.pay(amount, kind != "dead_blind")?;
        self.events.push(json!({
            "street": self.street, "kind": kind, "player": p.id, "paid_delta_cents": amount,
            "pot_before_cents": self.pot, "pot_after_cents": self.pot + amount,
            "stack_after_cents": p.remaining, "street_contribution_after_cents": p.live,
            "gross_contribution_after_cents": p.paid,
        }));
        self.pot += amount;
        Ok(())
    }

    fn by_seat_after(&self, seat: u8, include: impl Fn(&Player) -> bool) -> Vec<usize> {
        let mut indices: Vec<_> = (0..self.players.len())
            .filter(|&i| include(&self.players[i]))
            .collect();
        indices.sort_by_key(|&i| (self.players[i].seat <= seat, self.players[i].seat));
        indices
    }

    pub fn position_players(&mut self) -> bool {
        let order = self.by_seat_after(self.button, |p| p.active);
        let Some(&button) = order.last() else {
            return false;
        };
        if !(2..=6).contains(&order.len()) || self.players[button].seat != self.button {
            return false;
        }
        let (sb, bb) = if order.len() == 2 {
            (button, order[0])
        } else {
            (order[0], order[1])
        };
        if self.sb_player != Some(sb) || self.bb_player != Some(bb) {
            return false;
        }
        if order.len() == 2 {
            self.players[button].position = Some("BTN/SB");
            self.players[bb].position = Some("BB");
        } else {
            for (&index, &position) in order[2..]
                .iter()
                .zip(&["UTG", "HJ", "CO", "BTN"][6 - order.len()..])
            {
                self.players[index].position = Some(position);
            }
            self.players[sb].position = Some("SB");
            self.players[bb].position = Some("BB");
        }
        self.next_from = self.players[bb].seat;
        true
    }

    fn highest(&self) -> Money {
        self.players.iter().map(|p| p.live).max().unwrap_or(0)
    }

    fn to_match(&self) -> Money {
        let actual = self.highest();
        if self.street == Street::Preflop
            && !self.had_refund
            && self.players.iter().filter(|p| p.can_act()).count() >= 2
        {
            actual.max(self.bb)
        } else {
            actual
        }
    }

    fn active_count(&self) -> usize {
        self.players.iter().filter(|p| p.eligible()).count()
    }

    fn pending(&self, player: &Player, high: Money) -> bool {
        player.can_act()
            && (player.live < high
                || (!player.acted && self.players.iter().filter(|p| p.can_act()).count() >= 2))
    }

    pub fn decisions_complete(&self) -> bool {
        self.active_count() <= 1
            || !self
                .players
                .iter()
                .any(|p| self.pending(p, self.to_match()))
    }

    pub fn begin_street(&mut self, street: Street, board: Vec<String>) -> Fallible<()> {
        if !self.decisions_complete() || self.active_count() < 2 {
            return Err(failure(
                ErrCode::InvalidAction,
                "Street advanced before a valid betting round ended",
            ));
        }
        self.street = street;
        self.board = board;
        self.next_from = self.button;
        self.min_raise = self.bb;
        self.had_refund = false;
        for player in &mut self.players {
            player.live = 0;
            player.acted = false;
        }
        let players = self
            .by_seat_after(self.button, Player::eligible)
            .into_iter()
            .map(|index| (index, self.players[index].remaining))
            .collect();
        self.snapshots.push(Snapshot {
            street,
            board: self.board.clone(),
            pot_cents: self.pot,
            players,
        });
        self.events.push(
            json!({"street":street, "kind":"board", "board":self.board, "pot_cents":self.pot}),
        );
        Ok(())
    }

    pub fn action(&mut self, actor: usize, kind: Move, all_in: bool) -> Fallible<()> {
        let high = self.to_match();
        let expected = self
            .by_seat_after(self.next_from, |p| self.pending(p, high))
            .first()
            .copied();
        if self.had_refund || self.active_count() < 2 || expected != Some(actor) {
            return Err(failure(
                ErrCode::InvalidAction,
                "Action is out of turn or the betting round is closed",
            ));
        }
        let player = &self.players[actor];
        let prior = player.live;
        let facing = high - prior;
        let pot = self.pot;
        let max_opponent = self
            .players
            .iter()
            .enumerate()
            .filter(|(i, p)| *i != actor && p.eligible())
            .map(|(_, p)| p.live + p.remaining)
            .max()
            .unwrap_or(0);
        let upcoming = self.players.iter().filter(|p| p.can_act()).count() >= 2;
        let (paid, announced, raise_to, increment) = match kind {
            Move::Fold => (0, None, None, None),
            Move::Check if facing == 0 => (0, None, None, None),
            Move::Call(amount) if amount > 0 && amount == facing.min(player.remaining) => {
                (amount, Some(amount), None, None)
            }
            Move::Bet(amount)
                if high == 0
                    && upcoming
                    && amount > 0
                    && (amount >= self.bb || amount == player.remaining) =>
            {
                (amount, Some(amount), None, None)
            }
            Move::Raise { increment, to }
                if upcoming
                    && high > 0
                    && to > high
                    && increment == to - high
                    && (increment >= self.min_raise || to - prior == player.remaining)
                    && (!player.acted || facing >= self.min_raise) =>
            {
                (to - prior, Some(to), Some(to), Some(increment))
            }
            _ => {
                return Err(failure(
                    ErrCode::InvalidAction,
                    "Check, call, bet or raise disagrees with the ledger",
                ))
            }
        };
        if all_in && (paid == 0 || paid != player.remaining) {
            return Err(failure(
                ErrCode::InvalidAction,
                "All-in amount must use the remaining stack",
            ));
        }
        let full_raise = matches!(kind, Move::Bet(amount) if amount >= self.bb)
            || increment.is_some_and(|amount| amount >= self.min_raise);
        if full_raise {
            self.min_raise = increment.unwrap_or(paid);
            for player in &mut self.players {
                player.acted = false;
            }
        }
        let player = &mut self.players[actor];
        if paid > 0 {
            player.pay(paid, true)?;
        }
        player.acted = true;
        if kind == Move::Fold {
            player.folded = true;
        }
        self.next_from = player.seat;
        self.pot += paid;
        let is_all_in = paid > 0 && player.remaining == 0;
        if self.street == Street::Preflop {
            self.preflop.push(PreflopAction {
                player: actor,
                kind,
                all_in: is_all_in,
                full_raise,
            });
        }
        let capped = announced.map(|amount| match kind {
            Move::Bet(_) => amount.min(max_opponent.saturating_sub(prior)),
            Move::Raise { .. } => amount.min(max_opponent),
            _ => amount,
        });
        let percentage = |amount: Money, denominator: Money| {
            (denominator > 0).then(|| 100. * amount as f64 / denominator as f64)
        };
        let sizing = match kind {
            Move::Bet(amount) => json!({
                "hint_only":true, "bet_pct_pot":capped.and_then(|a| percentage(a, pot)),
                "announced_bet_pct_pot":percentage(amount, pot)
            }),
            Move::Raise { to, increment } => json!({
                "hint_only":true, "raise_to_multiple":to as f64 / high as f64,
                "effective_raise_to_multiple":capped.map(|a| a as f64 / high as f64),
                "announced_raise_increment_pct_pot_after_call":percentage(increment, pot+facing),
                "raise_increment_pct_pot_after_call":capped.and_then(|a| percentage((a-high).max(0), pot+facing))
            }),
            _ => Value::Null,
        };
        self.events.push(json!({
            "street":self.street, "kind":kind.name(), "player":player.id, "pot_before_cents":pot,
            "pot_after_cents":self.pot, "to_call_cents":facing, "street_contribution_before_cents":prior,
            "paid_delta_cents":paid, "announced_amount_cents":announced, "raise_to_cents":raise_to,
            "raise_increment_cents":increment, "effective_amount_cents":capped, "is_all_in":is_all_in,
            "stack_after_cents":player.remaining, "street_contribution_after_cents":player.live,
            "gross_contribution_after_cents":player.paid, "sizing_hint":sizing
        }));
        Ok(())
    }

    pub fn refund(&mut self, actor: usize, amount: Money) -> Fallible<()> {
        let other = self
            .players
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != actor)
            .map(|(_, player)| player.live)
            .max()
            .unwrap_or(0);
        let high = self.players[actor].live;
        if self
            .players
            .iter()
            .enumerate()
            .any(|(i, p)| i != actor && p.can_act() && p.live < high)
        {
            return Err(failure(
                ErrCode::InvalidAction,
                "Refund before opponents finished responding",
            ));
        }
        let p = &mut self.players[actor];
        if amount <= 0 || self.had_refund || p.folded || p.live - other != amount {
            return Err(failure(
                ErrCode::InvalidAction,
                "Refund does not match the uncalled contribution",
            ));
        }
        p.remaining += amount;
        p.refunded += amount;
        p.live -= amount;
        self.had_refund = true;
        self.events.push(json!({
            "street":self.street, "kind":"refund", "player":p.id, "amount_cents":amount,
            "pot_before_cents":self.pot, "pot_after_cents":self.pot-amount, "stack_after_cents":p.remaining
        }));
        self.pot -= amount;
        Ok(())
    }
}
