// SPDX-License-Identifier: AGPL-3.0-or-later
use super::*;
use ledger::PreflopAction;

#[derive(Default)]
pub(super) struct Context {
    voluntary: Vec<PreflopAction>,
    tags: BTreeSet<&'static str>,
    aggression: usize,
}

impl Context {
    pub fn from_ledger(ledger: &Ledger) -> Self {
        let mut context = Self::default();
        let mut contributors = BTreeSet::new();
        let mut cold_call = false;
        for &event in &ledger.preflop {
            match event.kind {
                Move::Fold => continue,
                Move::Check => {
                    if context.aggression == 0 {
                        context.tags.insert("limped_or_walk");
                    }
                }
                Move::Call(_) if context.aggression == 0 => {
                    context.tags.insert("limp");
                }
                Move::Call(_) if !contributors.contains(&event.player) => {
                    cold_call = true;
                    if context.aggression >= 2 {
                        context.tags.insert("cold_call_3bet_or_higher");
                    }
                }
                Move::Raise { .. } => {
                    if cold_call && context.aggression == 1 && !contributors.contains(&event.player)
                    {
                        context.tags.insert("squeeze");
                    }
                    if context.aggression >= 2 && !contributors.contains(&event.player) {
                        context.tags.insert("cold_4bet_or_higher");
                    }
                    if !event.full_raise {
                        context.tags.insert("incomplete_raise");
                    }
                    if cold_call {
                        context.tags.insert("call_before_later_raise");
                    }
                    cold_call = false;
                    context.aggression += 1;
                }
                _ => {}
            }
            contributors.insert(event.player);
            context.voluntary.push(event);
        }
        context
    }

    pub fn diagnostic(&self, ledger: &Ledger) -> Value {
        let actions: Vec<_> = ledger
            .events
            .iter()
            .filter(|event| event["street"] == "preflop")
            .map(|event| {
                let mut report = event.clone();
                for name in ["raise_to", "raise_increment", "paid_delta", "to_call"] {
                    if let Some(cents) = event[format!("{name}_cents")].as_i64() {
                        report[format!("{name}_bb")] = json!(bb(cents, ledger.bb));
                    }
                }
                report
            })
            .collect();
        let pot_type = match self.aggression {
            0 => "unraised",
            1 => "SRP",
            2 => "3BP",
            3 => "4BP",
            _ => "5BP_or_higher",
        };
        json!({"pot_type":pot_type,"aggressive_actions":self.aggression,
            "context":self.tags,"actions":actions,"chart_sizings":"not_reported"})
    }

    pub fn candidates(
        &self,
        ledger: &Ledger,
        pair: &[(usize, Money)],
    ) -> Option<(Vec<Value>, Vec<Value>)> {
        let [(oop, _), (ip, _)] = pair else {
            return None;
        };
        let participants = [*oop, *ip];
        let (last, raises) = self.voluntary.split_last()?;
        if !self.tags.is_empty()
            || !matches!(last.kind, Move::Call(_))
            || raises.is_empty()
            || self
                .voluntary
                .iter()
                .any(|ev| !participants.contains(&ev.player) || ev.all_in)
            || raises
                .iter()
                .any(|ev| !matches!(ev.kind, Move::Raise { .. }) || !ev.full_raise)
            || self
                .voluntary
                .windows(2)
                .any(|events| events[0].player == events[1].player)
        {
            return None;
        }
        let mut paths = [Vec::new(), Vec::new()];
        for (index, event) in self.voluntary.iter().enumerate() {
            let side = usize::from(event.player == *ip);
            let position = ledger.players[event.player].position?;
            let rival = ledger.players[participants[1 - side]].position?;
            let spot = match index {
                0 => format!("{position} open"),
                1 => format!("{position} vs {rival} open"),
                2 => format!("{position} open vs {rival} 3-bet"),
                _ => format!("{position} {index}-bet vs {rival} {}-bet", index + 1),
            };
            let action = if index == raises.len() { "c" } else { "r" };
            paths[side].push(json!({"spot":spot,"action":action}));
        }
        let [oop_path, ip_path] = paths;
        Some((oop_path, ip_path))
    }
}

pub(super) fn prepare_input(
    ledger: &Ledger,
    flop: &ledger::Snapshot,
    range_set: &str,
    paths: (Vec<Value>, Vec<Value>),
) -> Result<(Value, Value), String> {
    let [(oop, oop_stack), (ip, ip_stack)] = flop.players.as_slice() else {
        unreachable!()
    };
    let (oop, ip) = (&ledger.players[*oop], &ledger.players[*ip]);
    let inspect = |player: &Player| -> Vec<String> {
        if player.cards.len() == 2 {
            vec![player.cards.concat()]
        } else {
            Vec::new()
        }
    };
    let mut input = json!({
        "range_set":range_set,"oop_position":oop.position,"ip_position":ip.position,
        "oop_path":paths.0,"ip_path":paths.1,"board":flop.board,
        "inspect_combos":{"oop":inspect(oop),"ip":inspect(ip)},
        "effective_stack_preflop_bb":bb(oop.starting.min(ip.starting),ledger.bb),
        "effective_stack_postflop_bb":bb((*oop_stack).min(*ip_stack),ledger.bb)
    });
    let (version, sha256, nominal) =
        crate::range_manager::check_chart_paths(&input).map_err(|error| {
            error.into_value()["error_code"]
                .as_str()
                .unwrap_or("RANGE_SCHEMA_INVALID")
                .to_owned()
        })?;
    input["expected_source_sha256"] = json!(sha256);
    let chart = json!({"range_set":range_set,"source_version":version,"source_sha256":sha256,"nominal_stack_bb":nominal});
    Ok((input, chart))
}
