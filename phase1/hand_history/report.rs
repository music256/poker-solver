// SPDX-License-Identifier: AGPL-3.0-or-later
use super::*;

impl Hand {
    pub(super) fn output(mut self, request: Request) -> Value {
        let ledger = &self.ledger;
        let settled = &self.settlement;
        let contributions: Money = ledger.players.iter().map(|p| p.paid).sum();
        let refunds: Money = ledger.players.iter().map(|p| p.refunded).sum();
        let external_additions = ledger.drop.unwrap_or(0);
        let computed = contributions - refunds + external_additions;
        let fees = &settled.reported.fees;
        let active = ledger.players.iter().filter(|p| p.active).count();
        let flop = ledger.snapshots.first();
        let count = flop.map_or(0, |s| s.players.len());
        let summary_awards = &settled.reported.awards;
        let actual_awards = if settled.awards.is_empty() {
            summary_awards
        } else {
            &settled.awards
        };
        let awards: Money = actual_awards.values().sum();
        let fees_total: Money = fees.values().sum();
        let reported = settled.reported.total;
        let cuts_verified = fees.contains_key("rake");
        let debit_matches = cuts_verified && ledger.pot == awards + fees_total;
        let consistent_awards = summary_awards
            .iter()
            .all(|(i, a)| actual_awards.get(i) == Some(a))
            && actual_awards
                .keys()
                .all(|&i| ledger.players[i].active && !ledger.players[i].folded);
        let accounting =
            if self.unverified_money || (self.warnings.contains("RIT_PRESENT") && !debit_matches) {
                "UNVERIFIED"
            } else if reported.is_none() {
                "NOT_REPORTED"
            } else if reported != Some(computed)
                || computed != ledger.pot
                || !consistent_awards
                || (cuts_verified && !debit_matches)
            {
                self.reasons.insert("MONEY_ACCOUNTING_MISMATCH");
                "MISMATCH"
            } else if !cuts_verified || actual_awards.is_empty() {
                "UNVERIFIED"
            } else {
                "MATCH"
            };
        if accounting != "MATCH" {
            self.reasons.insert("POT_RECONCILIATION_UNVERIFIED");
        }
        if fees
            .iter()
            .any(|(&kind, &amount)| kind != "rake" && amount > 0)
        {
            self.warnings.insert("FEE_MODEL_LIMITATION");
        }
        if count == 0 {
            self.reasons.insert("NO_FLOP");
        }
        if count > 2 {
            self.reasons.insert("MULTIWAY_FLOP_UNSUPPORTED");
        }
        if active == 2 {
            self.reasons.insert("SHORT_HANDED_TABLE_UNSUPPORTED");
        }
        if (3..=5).contains(&active) && !request.allow_shorthanded_6max_proxy {
            self.reasons.insert("SHORT_HANDED_PROXY_OPT_IN_REQUIRED");
        }
        if request.range_set.is_none() {
            self.reasons.insert("RANGE_SET_NOT_SELECTED");
        }
        let snapshots: Vec<_> = ledger.snapshots.iter().map(|s| {
            let depth = (count == 2 && s.players.len() == 2).then(|| s.players[0].1.min(s.players[1].1));
            let stacks: Vec<_> = s.players.iter().map(|&(i, money)| {
                json!({"player":ledger.players[i].id,"stack_cents":money,"stack_bb":bb(money,ledger.bb)})
            }).collect();
            json!({"street":s.street,"board":s.board,"starting_pot_cents":s.pot_cents,
                "starting_pot_bb":bb(s.pot_cents,ledger.bb),"players":stacks,"effective_stack_cents":depth,
                "effective_stack_bb":depth.map(|d|bb(d,ledger.bb)),
                "spr":depth.filter(|_| s.pot_cents > 0).map(|d|bb(d,s.pot_cents))})
        }).collect();
        let (mut oop, mut ip, mut start, mut stack) = (None, None, None, None);
        let mut root = Value::Null;
        if let Some(f) = flop.filter(|f| f.players.len() == 2) {
            let [(oop_id, oop_stack), (ip_id, ip_stack)] = f.players.as_slice() else {
                unreachable!()
            };
            oop = ledger.players[*oop_id].position;
            ip = ledger.players[*ip_id].position;
            let effective = (*oop_stack).min(*ip_stack);
            start = Some(bb(
                ledger.players[*oop_id]
                    .starting
                    .min(ledger.players[*ip_id].starting),
                ledger.bb,
            ));
            stack = Some(bb(effective, ledger.bb));
            if effective == 0 {
                self.reasons.insert("PREFLOP_ALLIN_UNSUPPORTED");
            } else if accounting == "MATCH" {
                let pot_chips = engine_chips(f.pot_cents, ledger.bb);
                let stack_chips = engine_chips(effective, ledger.bb);
                if pot_chips.is_none() || stack_chips.is_none() {
                    self.reasons.insert("CHIP_CONVERSION_UNSUPPORTED");
                }
                let dead_blinds = ledger
                    .events
                    .iter()
                    .filter(|event| {
                        event["kind"] == "dead_blind"
                            || (matches!(event["kind"].as_str(), Some("small_blind" | "big_blind"))
                                && event["player"] != ledger.players[*oop_id].id
                                && event["player"] != ledger.players[*ip_id].id)
                    })
                    .filter_map(|event| event["paid_delta_cents"].as_i64())
                    .sum::<Money>();
                root = json!({"status":"diagnostic_only","street":"flop","board":f.board,
                    "starting_pot_bb":bb(f.pot_cents,ledger.bb),"starting_pot_cents":f.pot_cents,
                    "effective_stack_bb":stack,"effective_stack_cents":effective,"spr":bb(effective,f.pot_cents),
                    "starting_pot_chips":pot_chips,"effective_stack_chips":stack_chips,"dead_blinds_cents":dead_blinds});
            }
        }
        let postflop: Vec<_> = ledger
            .events
            .iter()
            .filter(|event| event["street"] != "preflop")
            .collect();
        let hints: Vec<_> = postflop
            .iter()
            .copied()
            .filter(|event| !event["sizing_hint"].is_null())
            .collect();
        if !hints.is_empty() {
            self.warnings.insert("SIZING_HINT_ONLY");
        }
        let runouts: Vec<_> = settled
            .runouts
            .iter()
            .map(|(&run, cards)| {
                let awards = settled
                    .runout_awards
                    .get(&run)
                    .map(|awards| serialize_awards(ledger, awards));
                json!({"run":run,"board":cards,"pot_awards":awards})
            })
            .collect();
        let get_fee = |name| fees.get(name).copied().map(dollars);
        let observed_fees = json!({"rake":get_fee("rake"),"jackpot":get_fee("jackpot"),"bingo":get_fee("bingo"),
            "fortune":get_fee("fortune"),"tax":get_fee("tax")});
        let context = mapping::Context::from_ledger(ledger);
        let paths = flop.and_then(|f| context.candidates(ledger, &f.players));
        if count == 2 && active > 2 && stack.is_some_and(|depth| depth > 0.) && paths.is_none() {
            self.reasons.insert("UNSUPPORTED_PREFLOP_LINE");
        }
        let mut prepared_input = Value::Null;
        let mut selected_chart = Value::Null;
        let mut range_error = None;
        if self.reasons.is_empty() {
            if let (Some(range_set), Some(flop), Some(paths)) =
                (request.range_set.as_deref(), flop, paths)
            {
                match mapping::prepare_input(ledger, flop, range_set, paths) {
                    Ok((input, chart)) => {
                        if chart["nominal_stack_bb"].as_f64() != start {
                            self.warnings.insert("STACK_DEPTH_APPROXIMATION");
                        }
                        if (3..=5).contains(&active) {
                            self.warnings.insert("SHORT_HANDED_CHART_APPROXIMATION");
                        }
                        self.warnings.insert("PREFLOP_SIZING_APPROXIMATION");
                        prepared_input = input;
                        selected_chart = chart;
                        root["status"] = json!("prepare_only");
                    }
                    Err(code) => range_error = Some(code),
                }
            }
        }
        let ready = !prepared_input.is_null();
        let mut blockers = codes(self.reasons);
        if let Some(code) = range_error {
            blockers.push(json!({"code":code}));
        }
        let available_range_sets = request
            .range_set
            .is_none()
            .then(crate::range_manager::available_range_sets);
        json!({
            "status":if accounting=="MISMATCH" {"ERROR"} else if ready {"OK"} else {"PARSED_UNSUPPORTED"},
            "error_code":(accounting=="MISMATCH").then_some("MONEY_ACCOUNTING_MISMATCH"),
            "hand_id":self.id,"format":"natural8_nlhe_cash","stakes":{"sb":dollars(ledger.sb),"bb":dollars(ledger.bb),
                "sb_cents":ledger.sb,"bb_cents":ledger.bb,"currency":"USD"},
            "active_player_count":active,"hero_position":self.hero.and_then(|i| ledger.players[i].position),
            "players":ledger.players,"flop_player_count":count,"oop_position":oop,"ip_position":ip,
            "effective_stack_preflop_bb":start,"effective_stack_postflop_bb":stack,"solver_root":root,
            "street_snapshots":snapshots,"ledger":ledger.events,"actual_postflop_line":postflop,"sizing_hints":hints,
            "cash_drop_cents":ledger.drop,"cashouts":settled.cashouts,"external_payouts":settled.external_payouts,"shared_board_prefix":settled.shared_prefix,
            "runouts":runouts,"observed_fees":observed_fees,"pot_awards":serialize_awards(ledger,actual_awards),
            "refund_total_cents":ledger.players.iter().map(|p|p.refunded).sum::<Money>(),
            "accounting_status":accounting,"pot_reconciliation":{"status":accounting,
                "computed_total":dollars(computed),"reported_total":reported.map(dollars),
                               "difference":reported.map(|r|dollars(computed-r)),"awards_total":dollars(awards),"deductions_total":dollars(fees_total),
               "contributions_total":dollars(contributions),"refunds_total":dollars(refunds),"external_additions_total":dollars(external_additions)},
            "range_set":request.range_set,"available_range_sets":available_range_sets,"selected_chart":selected_chart,
            "preflop_line":context.diagnostic(ledger),"ready_to_prepare":ready,"prepare_spot_input":prepared_input,"auto_solve":false,
            "required_solver_config":["rake","tree","settings"],
            "blocking_reasons":blockers,"warnings":codes(self.warnings)
        })
    }
}

fn codes(reasons: BTreeSet<&str>) -> Vec<Value> {
    reasons
        .into_iter()
        .map(|code| json!({"code":code}))
        .collect()
}

fn serialize_awards(ledger: &Ledger, awards: &BTreeMap<usize, Money>) -> Vec<Value> {
    awards
        .iter()
        .map(|(&index, &amount)| json!({"player":ledger.players[index].id,"award_cents":amount}))
        .collect()
}

pub(crate) fn call(args: &Value) -> Value {
    let run = || {
        let request: Request = serde_json::from_value(args.clone()).map_err(|_| {
            failure(
                ErrCode::InvalidHh,
                "Expected hand_history text and optional mapping options",
            )
        })?;
        let hand = parse(&request.hand_history)?;
        Ok(hand.output(request))
    };
    run().unwrap_or_else(|error: Failure| json!({
        "status":"ERROR","error_code":error.code,"error":error.message,"line":error.line,"auto_solve":false,
        "ready_to_prepare":false,"prepare_spot_input":null,"solver_root":null,"flop_player_count":null,
        "effective_stack_preflop_bb":null,"effective_stack_postflop_bb":null,"oop_position":null,"ip_position":null,
        "blocking_reasons":[{"code":error.code}],"accounting_status":"UNVERIFIED"
    }))
}

pub(crate) fn tool() -> Value {
    json!({"name":"parse_hand_history","description":"Parse one completed Natural8/GG Rush & Cash NLHE hand for offline study. No solve job is started.",
        "inputSchema":{"type":"object","required":["hand_history"],"additionalProperties":false,"properties":{
            "hand_history":{"type":"string","minLength":1,"maxLength":MAX_BYTES},
            "range_set":{"type":"string","description":"Explicit local chart selection. Omit to parse only."},
            "allow_shorthanded_6max_proxy":{"type":"boolean","default":false}
        }}
    })
}
