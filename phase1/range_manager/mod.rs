// SPDX-License-Identifier: AGPL-3.0-or-later
mod prepared_cache;
mod source;

use postflop_solver::{card_from_str, card_to_string, Range};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use source::{Action, Chart, Installation, SourceIdentity};
use std::collections::{BTreeMap, BTreeSet};

const SCHEMA_VERSION: &str = "1.0";
const METHOD: &str = "product_of_raw_action_frequencies";
const POSITIONS: [&str; 10] = ["UTG", "UTG+1", "UTG+2", "LJ", "HJ", "CO", "BTN", "SB", "BB", "MP"];
const RANKS: &[u8; 13] = b"23456789TJQKA";

#[derive(Debug)]
pub(super) struct RangeError(Value);
type RangeResult<T> = Result<T, RangeError>;

impl RangeError {
    pub(super) fn into_value(self) -> Value {
        self.0
    }

    fn with(mut self, key: &str, value: impl Serialize) -> Self {
        self.0[key] = json!(value);
        self
    }
}

fn error(code: &'static str, message: impl Into<String>) -> RangeError {
    let message = message.into();
    RangeError(json!({"status":"ERROR", "error_code":code, "error":message}))
}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Step {
    spot: String,
    action: Action,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Inspections {
    #[serde(default)]
    oop: Vec<String>,
    #[serde(default)]
    ip: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Override {
    #[serde(default)]
    enabled: bool,
    mode: Option<String>,
    reason: Option<String>,
    #[serde(default)]
    oop: BTreeMap<String, f64>,
    #[serde(default)]
    ip: BTreeMap<String, f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PrepareRequest {
    expected_source_sha256: Option<String>,
    range_set: String,
    effective_stack_preflop_bb: Option<f64>,
    effective_stack_postflop_bb: Option<f64>,
    oop_position: String,
    ip_position: String,
    oop_path: Vec<Step>,
    ip_path: Vec<Step>,
    board: Vec<String>,
    #[serde(default)]
    inspect_combos: Inspections,
    range_override: Option<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListRequest {
    range_set: Option<String>,
    search: Option<String>,
    #[serde(default)]
    include_spots: bool,
    #[serde(default)]
    offset: usize,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Stats {
    hand_classes: usize,
    physical_combos_before: usize,
    physical_combos_after: usize,
    weighted_combos_before: f64,
    weighted_combos_after: f64,
}

#[derive(Serialize)]
struct Inspection {
    combo: String,
    hand_class: String,
    weight: f64,
}

#[derive(Deserialize, Serialize)]
struct Prepared {
    schema_version: String,
    calculation_method: String,
    source: SourceIdentity,
    canonical_input: Value,
    resolved_ranges: BTreeMap<String, String>,
    statistics: BTreeMap<String, Stats>,
    override_audit: Value,
}

fn words(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_ascii_lowercase).collect()
}

fn suggestions(chart: &Chart, requested: &str) -> Vec<String> {
    let tokens = words(requested);
    let mut scored: Vec<_> = chart.spots.keys().filter_map(|name| {
        let candidate = words(name);
        let shared = tokens.iter().filter(|word| candidate.contains(word)).count();
        (shared > 0).then_some((
            std::cmp::Reverse((tokens.first() == candidate.first(), shared)),
            name,
        ))
    }).collect();
    scored.sort_unstable();
    scored.into_iter().take(5).map(|(_, name)| name.clone()).collect()
}

pub(super) fn list(args: &Value) -> RangeResult<Value> {
    let request: ListRequest = serde_json::from_value(args.clone())
        .map_err(|_| error("RANGE_CONFIG_INVALID", "Invalid list_ranges arguments"))?;
    let installation = Installation::discover()?;
    let selected = request.range_set.as_deref();
    let names = match selected {
        Some(name) => vec![name],
        None => installation.names().collect(),
    };
    let mut sets = Vec::new();
    let mut valid = 0;
    for name in names {
        let chart = match installation.load(name) {
            Ok(chart) => chart,
            Err(err) if selected.is_none() => {
                sets.push(err.with("validation", "invalid").into_value());
                continue;
            }
            Err(err) => return Err(err),
        };
        valid += 1;
        let mut item = json!(chart.identity);
        item["validation"] = json!("valid");
        if request.include_spots || request.search.is_some() {
            let search = words(request.search.as_deref().unwrap_or("")).join(" ");
            let matching: Vec<_> = chart.spots.keys()
                .filter(|name| words(name).join(" ").contains(&search))
                .collect();
            let page: Vec<_> = matching.iter().skip(request.offset).take(40).copied().collect();
            item["spot_names"] = json!(page);
            item["matched_spots"] = json!(matching.len());
            let next = request.offset.saturating_add(page.len());
            if next < matching.len() {
                item["next_offset"] = json!(next);
            }
            if matching.is_empty() && !search.is_empty() {
                item["suggestions"] = json!(suggestions(&chart, &search));
            }
        }
        sets.push(item);
    }
    if valid == 0 {
        return Err(error("RANGE_SET_NOT_FOUND", "No configured range set could be loaded")
            .with("range_sets", sets));
    }
    Ok(json!({"status":"OK", "range_sets":sets}))
}

fn valid_class(hand: &str) -> bool {
    match hand.as_bytes() {
        [a, b] => a == b && RANKS.contains(a),
        [a, b, b's' | b'o'] => match (RANKS.iter().position(|r| r == a), RANKS.iter().position(|r| r == b)) {
            (Some(a), Some(b)) => a > b,
            _ => false,
        },
        _ => false,
    }
}

fn parse_card(card: &str) -> Option<u8> {
    match card.as_bytes() {
        [rank, suit] if RANKS.contains(rank) && b"cdhs".contains(suit) => card_from_str(card).ok(),
        _ => None,
    }
}

fn card_name(card: u8) -> String {
    card_to_string(card).expect("card ID generated by engine or validated above")
}

fn normalize_board(board: &[String]) -> RangeResult<(Vec<String>, u64)> {
    if !(3..=5).contains(&board.len()) {
        return Err(error("INVALID_BOARD", "Expected three to five board cards"));
    }
    let mut ids = Vec::with_capacity(board.len());
    let mut mask = 0u64;
    for card in board {
        let id = parse_card(card).ok_or_else(|| error("INVALID_BOARD", "Invalid board card notation"))?;
        if mask & (1 << id) != 0 {
            return Err(error("INVALID_BOARD", "Duplicate board card"));
        }
        mask |= 1 << id;
        ids.push(id);
    }
    ids[..3].sort_unstable();
    Ok((ids.into_iter().map(card_name).collect(), mask))
}

fn hand_class(a: u8, b: u8) -> String {
    let (high, low) = (a.max(b), a.min(b));
    let mut hand = String::with_capacity(3);
    hand.push(RANKS[(high / 4) as usize] as char);
    hand.push(RANKS[(low / 4) as usize] as char);
    if high / 4 != low / 4 {
        hand.push(if high % 4 == low % 4 { 's' } else { 'o' });
    }
    hand
}

fn combo_name(high: u8, low: u8) -> String {
    card_name(high) + &card_name(low)
}

fn parse_combo(combo: &str) -> Option<(u8, u8)> {
    if combo.len() != 4 {
        return None;
    }
    let (a, b) = (parse_card(combo.get(..2)?)?, parse_card(combo.get(2..)?)?);
    (a != b).then_some((a.max(b), a.min(b)))
}

fn blocked(high: u8, low: u8, board: u64) -> bool {
    board & ((1 << high) | (1 << low)) != 0
}

fn combos_by_class() -> BTreeMap<String, Vec<(u8, u8)>> {
    let mut classes: BTreeMap<String, Vec<_>> = BTreeMap::new();
    for high in 1..52 {
        for low in 0..high {
            classes.entry(hand_class(high, low)).or_default().push((high, low));
        }
    }
    classes
}

fn validate_path(chart: &Chart, position: &str, path: &[Step]) -> RangeResult<()> {
    if !POSITIONS.contains(&position) || !(1..=24).contains(&path.len()) {
        return Err(error("INVALID_ACTION_PATH", "Expected a heads-up position and 1–24 chart actions")
            .with("position", position));
    }
    let mut visited = BTreeSet::new();
    for (index, step) in path.iter().enumerate() {
        if !chart.spots.contains_key(&step.spot) {
            return Err(error("SPOT_NOT_FOUND", "No chart entry for this line in the selected set. Unsupported lines require manual ranges.")
                .with("range_set", &chart.identity.range_set)
                .with("requested_spot", &step.spot)
                .with("suggestions", suggestions(chart, &step.spot))
                .with("auto_substitution", false));
        }
        if step.spot.split_whitespace().next() != Some(position)
            || !visited.insert(step.spot.as_str())
            || (index + 1 != path.len() && matches!(step.action, Action::Jam | Action::Fold))
        {
            return Err(error("INVALID_ACTION_PATH", "Each spot must belong to its player. A path cannot repeat a decision or continue after a jam or fold.")
                .with("position", position)
                .with("spot", &step.spot));
        }
    }
    Ok(())
}

fn stack(value: Option<f64>) -> RangeResult<Option<f64>> {
    if value.is_some_and(|amount| !amount.is_finite() || amount <= 0.) {
        return Err(error("INVALID_ACTION_PATH", "Stack depths must be positive numbers in bb"));
    }
    Ok(value)
}

fn apply_override(
    raw: Option<Value>,
    classes: &BTreeMap<String, Vec<(u8, u8)>>,
    board: u64,
) -> RangeResult<Option<Override>> {
    let Some(raw) = raw else { return Ok(None) };
    let invalid = |message| error("INVALID_OVERRIDE", message);
    let spec: Override = serde_json::from_value(raw).map_err(|_| invalid("Invalid override fields or weight type"))?;
    if !spec.enabled {
        if spec.oop.is_empty() && spec.ip.is_empty() {
            return Ok(None);
        }
        return Err(invalid("Set enabled=true explicitly to change weights"));
    }
    if spec.mode.as_deref() != Some("replace_final_weight")
        || spec.reason.as_ref().is_none_or(|reason| reason.trim().is_empty() || reason.len() > 512)
        || (spec.oop.is_empty() && spec.ip.is_empty())
    {
        return Err(invalid("Provide replace_final_weight, a reason and at least one hand weight"));
    }
    for (hand, weight) in spec.oop.iter().chain(&spec.ip) {
        let combos = classes.get(hand).ok_or_else(|| invalid("Invalid override hand class"))?;
        if !(0. ..=1.).contains(weight) || (*weight > 0. && *weight as f32 == 0.) {
            return Err(invalid("Override weight must be 0–1 and representable by the engine"));
        }
        if *weight > 0. && combos.iter().all(|&(a, b)| blocked(a, b, board)) {
            return Err(invalid("All physical combos for that override collide with the board").with("hand_class", hand));
        }
    }
    Ok(Some(spec))
}

fn stats(
    classes: &BTreeMap<String, Vec<(u8, u8)>>,
    weights: &BTreeMap<String, f64>,
    board: u64,
) -> Stats {
    let mut summary = Stats {
        hand_classes: 0,
        physical_combos_before: 0,
        physical_combos_after: 0,
        weighted_combos_before: 0.,
        weighted_combos_after: 0.,
    };
    for (hand, &weight) in weights {
        if weight == 0. {
            continue;
        }
        let combos = &classes[hand];
        let legal = combos.iter().filter(|&&(a, b)| !blocked(a, b, board)).count();
        summary.hand_classes += 1;
        summary.physical_combos_before += combos.len();
        summary.physical_combos_after += legal;
        summary.weighted_combos_before += weight * combos.len() as f64;
        summary.weighted_combos_after += weight * legal as f64;
    }
    summary
}

fn resolve_range(
    classes: &BTreeMap<String, Vec<(u8, u8)>>,
    weights: &BTreeMap<String, f64>,
    board: u64,
    player: &str,
) -> RangeResult<String> {
    let mut tokens = Vec::new();
    for (hand, &weight) in weights {
        if weight == 0. {
            continue;
        }
        let combos = &classes[hand];
        let weight = weight as f32;
        if weight == 0. {
            return Err(error("INVALID_ACTION_PATH", "A nonzero path weight is below the engine's f32 precision")
                .with("player", player).with("hand_class", hand));
        }
        if combos.iter().all(|&(a, b)| !blocked(a, b, board)) {
            tokens.push(format!("{hand}:{weight}"));
        } else {
            tokens.extend(combos.iter().filter(|&&(a, b)| !blocked(a, b, board))
                .map(|&(a, b)| format!("{}:{weight}", combo_name(a, b))));
        }
    }
    if tokens.is_empty() {
        return Err(error("EMPTY_FINAL_RANGE", "No positive-weight combos remain after board removal").with("player", player));
    }
    let range = tokens.join(",");
    let parsed: Range = range.parse().map_err(|_| {
        error("INVALID_ACTION_PATH", "The engine rejected the generated range").with("player", player)
    })?;
    for (hand, combos) in classes {
        for &(high, low) in combos {
            let expected = if blocked(high, low, board) { 0. } else { weights[hand] as f32 };
            if parsed.get_weight_by_cards(high, low) != expected {
                return Err(error("INVALID_ACTION_PATH", "Engine range round-trip changed a physical combo weight")
                    .with("player", player));
            }
        }
    }
    Ok(range)
}

fn inspect(
    combos: &[String],
    weights: &BTreeMap<String, f64>,
    mask: u64,
    player: &str,
    warnings: &mut Vec<Value>,
) -> RangeResult<Vec<Inspection>> {
    if combos.len() > 32 {
        return Err(error("INVALID_COMBO", "Inspect at most 32 combos per player"));
    }
    let mut result = Vec::new();
    let mut seen = BTreeSet::new();
    for combo in combos {
        let (high, low) = parse_combo(combo).ok_or_else(|| {
            error("INVALID_COMBO", "Expected two distinct cards with valid ranks and suits")
                .with("player", player).with("combo", combo)
        })?;
        let canonical = combo_name(high, low);
        if blocked(high, low, mask) {
            return Err(error("INVALID_COMBO", "Inspected combo collides with the board")
                .with("reason", "board_collision").with("player", player).with("combo", canonical));
        }
        if seen.insert((high, low)) {
            let hand = hand_class(high, low);
            let weight = weights[&hand];
            if weight == 0. {
                warnings.push(json!({"code":"COMBO_NOT_IN_RANGE", "player":player, "combo":canonical, "weight":0}));
            }
            result.push(Inspection { combo: canonical, hand_class: hand, weight });
        }
    }
    Ok(result)
}

pub(super) fn check_chart_paths(args: &Value) -> RangeResult<(String, String, u32)> {
    let request: PrepareRequest = serde_json::from_value(args.clone())
        .map_err(|_| error("INVALID_ACTION_PATH", "Invalid chart mapping arguments"))?;
    let chart = Installation::discover()?.load(&request.range_set)?;
    let (_, mask) = normalize_board(&request.board)?;
    let classes = combos_by_class();
    validate_path(&chart, &request.oop_position, &request.oop_path)?;
    validate_path(&chart, &request.ip_position, &request.ip_path)?;
    for path in [&request.oop_path, &request.ip_path] {
        let compatible = classes.iter().any(|(class, combos)| {
            path.iter().all(|step| chart.frequency(&step.spot, class, step.action) > 0.)
                && combos.iter().any(|&(hi, lo)| !blocked(hi, lo, mask))
        });
        if !compatible {
            return Err(error("EMPTY_FINAL_RANGE", "Chart action path has no combos on the flop"));
        }
    }
    Ok((chart.identity.version, chart.identity.sha256, chart.identity.nominal_stack_bb))
}

pub(super) fn available_range_sets() -> Vec<String> {
    let Ok(installation) = Installation::discover() else { return Vec::new() };
    installation.names().filter(|name| installation.load(name).is_ok()).map(str::to_owned).collect()
}

pub(super) fn prepare(args: &Value) -> RangeResult<Value> {
    let request: PrepareRequest = serde_json::from_value(args.clone())
        .map_err(|_| error("INVALID_ACTION_PATH", "Invalid prepare_spot arguments or action; use j, r, c or f"))?;
    let chart = Installation::discover()?.load(&request.range_set)?;
    if request.expected_source_sha256.as_ref().is_some_and(|sha| sha != &chart.identity.sha256) {
        return Err(error("RANGE_SOURCE_CHANGED", "The selected chart changed after the hand history mapping"));
    }
    let (board, mask) = normalize_board(&request.board)?;
    let preflop = stack(request.effective_stack_preflop_bb)?;
    let postflop = stack(request.effective_stack_postflop_bb)?;
    if request.oop_position == request.ip_position {
        return Err(error("INVALID_ACTION_PATH", "OOP and IP must be different heads-up positions"));
    }
    validate_path(&chart, &request.oop_position, &request.oop_path)?;
    validate_path(&chart, &request.ip_position, &request.ip_path)?;

    let classes = combos_by_class();
    let overrides = apply_override(request.range_override, &classes, mask)?;
    let mut warnings = Vec::new();
    if let Some(actual) = preflop.filter(|actual| *actual != f64::from(chart.identity.nominal_stack_bb)) {
        warnings.push(json!({"code":"STACK_DEPTH_APPROXIMATION", "effective_stack_preflop_bb":actual,
            "nominal_stack_bb":chart.identity.nominal_stack_bb}));
    }
    if overrides.is_some() {
        warnings.push(json!({"code":"RANGE_OVERRIDE_ACTIVE", "authorization":"reported_by_client"}));
    }

    let mut audit = json!({"enabled":false});
    if let Some(spec) = &overrides {
        audit = json!({"enabled":true, "mode":spec.mode, "reason":spec.reason});
    }
    let mut ranges = BTreeMap::new();
    let mut statistics = BTreeMap::new();
    let mut inspected = BTreeMap::new();
    for (player, path, inspect_combos) in [
        ("oop", &request.oop_path, &request.inspect_combos.oop),
        ("ip", &request.ip_path, &request.inspect_combos.ip),
    ] {
        let mut weights = BTreeMap::new();
        for hand in classes.keys() {
            let mut weight = 1.;
            for step in path {
                let frequency = chart.frequency(&step.spot, hand, step.action);
                let next = weight * frequency;
                if weight > 0. && frequency > 0. && next == 0. {
                    return Err(error("INVALID_ACTION_PATH", "The action path underflowed f64 precision")
                        .with("player", player));
                }
                weight = next;
            }
            weights.insert(hand.clone(), weight);
        }
        if let Some(spec) = &overrides {
            let replacements = if player == "oop" { &spec.oop } else { &spec.ip };
            let before = stats(&classes, &weights, mask);
            let mut changes = BTreeMap::new();
            for (hand, &replace) in replacements {
                let after = if replace == 0. { 0. } else { replace };
                let before = weights.insert(hand.clone(), after).expect("validated hand class");
                changes.insert(hand, json!({"before":before, "after":after}));
            }
            audit[player] = json!({"hand_weights":changes, "weighted_combos_before":before,
                "weighted_combos_after":stats(&classes, &weights, mask)});
        }
        let range = resolve_range(&classes, &weights, mask, player)?;
        let observed = inspect(inspect_combos, &weights, mask, player, &mut warnings)?;
        ranges.insert(player.to_owned(), range);
        statistics.insert(player.to_owned(), stats(&classes, &weights, mask));
        inspected.insert(player, observed);
    }
    let canonical_input = json!({
        "board":board,"effective_stack_preflop_bb":preflop,"effective_stack_postflop_bb":postflop,
        "oop_position":request.oop_position,"ip_position":request.ip_position,
        "oop_path":request.oop_path,"ip_path":request.ip_path
    });
    let prepared = Prepared {
        schema_version: SCHEMA_VERSION.into(),
        calculation_method: METHOD.into(),
        source: chart.identity,
        canonical_input,
        resolved_ranges: ranges,
        statistics,
        override_audit: audit,
    };
    let id = prepared_cache::store(&prepared)?;
    Ok(json!({
        "status":"OK", "prepared_range_id":id, "range_source":prepared.source,
        "range_manager_schema_version":prepared.schema_version, "calculation_method":METHOD,
        "action_trace":prepared.canonical_input, "statistics":prepared.statistics,
        "inspected_combos":inspected, "override_audit":prepared.override_audit, "warnings":warnings
    }))
}

pub(super) const PROVENANCE_FIELD: &str = "prepared_range_provenance";

// Phase 4B already wrote the snapshot in the checksummed solution input, as
// part of the same atomic publication as the solution. Keep its identity and
// use that historical record even if the chart or prepared cache disappears.
pub(super) fn solution_provenance(input: &Value) -> crate::R<Value> {
    let classification = &input["range_source"];
    let Some(snapshot) = input.get(PROVENANCE_FIELD) else {
        return Ok(match classification.as_str() {
            Some("benchmark" | "reference_solver" | "assumed" | "manual") => {
                json!({"status":"manual", "range_source":classification})
            }
            _ => json!({"status":"legacy_unavailable", "range_source":classification}),
        });
    };
    let corrupt = || crate::fail("CACHE_CORRUPTED: prepared provenance");
    let valid_id = |value: &Value| value.as_str().is_some_and(|id| crate::valid_id(id).is_ok());
    let id = &snapshot["prepared_range_id"];
    if classification != "prepared" || !valid_id(id) || id != &input["prepared_range_id"] {
        return Err(corrupt());
    }
    let required = [
        "schema_version", "calculation_method", "source", "canonical_input", "override_audit",
    ];
    let missing: Vec<_> = required.into_iter().filter(|key| snapshot.get(*key).is_none()).collect();
    if !missing.is_empty() {
        return Ok(json!({"status":"legacy_unavailable", "range_source":classification,
            "prepared_range_id":id, "missing_fields":missing}));
    }
    let source: SourceIdentity = serde_json::from_value(snapshot["source"].clone())
        .map_err(|_| corrupt())?;
    let canonical = &snapshot["canonical_input"];
    let path = |side: &str| -> crate::R<Vec<Step>> {
        let steps: Vec<Step> = serde_json::from_value(canonical[side].clone()).map_err(|_| corrupt())?;
        if steps.is_empty() || steps.iter().any(|step| step.spot.trim().is_empty()) {
            return Err(corrupt());
        }
        Ok(steps)
    };
    let oop_path = path("oop_path")?;
    let ip_path = path("ip_path")?;
    let mut audit = snapshot["override_audit"].clone();
    let enabled = audit["enabled"].as_bool().ok_or_else(corrupt)?;
    if snapshot["schema_version"] != SCHEMA_VERSION || snapshot["calculation_method"] != METHOD
        || !valid_id(&snapshot["source"]["sha256"]) || !valid_id(&snapshot["source"]["semantic_sha256"])
        || source.range_set.is_empty() || source.version.is_empty()
        || canonical["oop_position"].as_str().is_none() || canonical["ip_position"].as_str().is_none()
        || canonical["oop_position"] == canonical["ip_position"] || canonical["board"] != input["board"]
    {
        return Err(corrupt());
    }
    let override_kind = if !enabled {
        if audit != json!({"enabled":false}) {
            return Err(corrupt());
        }
        "normal"
    } else {
        if audit["mode"] != "replace_final_weight"
            || !audit["reason"].as_str().is_some_and(|reason| !reason.trim().is_empty())
        {
            return Err(corrupt());
        }
        let mut count = 0;
        let mut changed = false;
        for side in ["oop", "ip"] {
            for weight in audit[side]["hand_weights"].as_object().ok_or_else(corrupt)?.values() {
                let before = weight["before"].as_f64().filter(|w| (0.0..=1.0).contains(w)).ok_or_else(corrupt)?;
                let after = weight["after"].as_f64().filter(|w| (0.0..=1.0).contains(w)).ok_or_else(corrupt)?;
                count += 1;
                changed |= before != after;
            }
        }
        if count == 0 {
            return Err(corrupt());
        }
        audit["authorization"] = json!("reported_by_client");
        if changed { "explicit_override" } else { "no_op_override" }
    };
    Ok(json!({
        "status":"verified", "range_source":classification, "prepared_range_id":id,
        "range_set":source.range_set, "source_version":source.version, "source_sha256":source.sha256,
        "calculation_method":METHOD, "oop_position":canonical["oop_position"],
        "ip_position":canonical["ip_position"], "oop_path":oop_path, "ip_path":ip_path,
        "override_enabled":enabled, "override_kind":override_kind, "override_audit":audit
    }))
}

pub(super) fn solve_input(args: &Value) -> RangeResult<Value> {
    if args.get(PROVENANCE_FIELD).is_some() {
        return Err(error("INVALID_INPUT", "Prepared range provenance is assigned by the server"));
    }
    let Some(id) = args.get("prepared_range_id") else { return Ok(args.clone()) };
    if args.get("ranges").is_some() || args.get("range_source").is_some() {
        return Err(error("INVALID_INPUT", "Supply prepared_range_id alone for ranges, or ranges and range_source for manual solving"));
    }
    let id = id.as_str().filter(|id| super::valid_id(id).is_ok())
        .ok_or_else(|| error("PREPARED_RANGE_NOT_FOUND", "Expected a valid prepared_range_id"))?;
    let prepared = prepared_cache::load(id)?;
    let live = Installation::discover().and_then(|installed| installed.load(&prepared.source.range_set));
    if !live.is_ok_and(|chart| chart.identity == prepared.source) {
        return Err(error("RANGE_SOURCE_CHANGED", "The prepared source is missing, changed or invalid. Restore it or prepare the spot again.")
            .with("range_set", &prepared.source.range_set));
    }
    let board: Vec<String> = serde_json::from_value(args["board"].clone())
        .map_err(|_| error("INVALID_BOARD", "Expected solve board cards"))?;
    let (board, _) = normalize_board(&board)?;
    if json!(board) != prepared.canonical_input["board"] {
        return Err(error("INVALID_BOARD", "Solve board must match the prepared board, including turn and river order"));
    }
    if let Some(postflop) = prepared.canonical_input["effective_stack_postflop_bb"].as_f64() {
        if args["effective_stack_bb"].as_f64() != Some(postflop) {
            return Err(error("INVALID_INPUT", "Solve stack must match the supplied prepared postflop stack"));
        }
    }
    let mut resolved = args.clone();
    resolved["board"] = json!(board);
    resolved["ranges"] = json!(prepared.resolved_ranges);
    resolved["range_source"] = json!("prepared");
    resolved[PROVENANCE_FIELD] = json!({
        "prepared_range_id":id, "schema_version":prepared.schema_version, "source":prepared.source,
        "calculation_method":prepared.calculation_method, "canonical_input":prepared.canonical_input,
        "statistics":prepared.statistics, "override_audit":prepared.override_audit
    });
    Ok(resolved)
}

pub(super) fn tool_definitions() -> Value {
    serde_json::from_str(include_str!("tools.json")).expect("Phase 4B tool schemas")
}
