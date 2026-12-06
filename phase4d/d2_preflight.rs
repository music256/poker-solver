// Appended to a copy of the Native source by build_d2_probe.py.
fn d2_samples(tree: &mut ActionTree, samples: &Value) -> R<Value> {
    let mut result = serde_json::Map::new();
    for (label, path) in samples.as_object().ok_or("preflight samples must be an object")? {
        let mut reached = 0;
        let path = path.as_array().ok_or("preflight path must be an array")?;
        let check = (|| -> R<Value> {
            for item in path {
                let token = text(item)?;
                if token.starts_with("turn:") || token.starts_with("river:") {
                    if !tree.is_chance_node() {
                        return Err(fail("abstract tree has no chance transition at token"));
                    }
                    continue; // The abstract tree skips the concrete chance card.
                }
                let action = tree.available_actions().iter().copied()
                    .find(|action| format!("{action:?}") == token)
                    .ok_or_else(|| format!("unavailable abstract action: {token}"))?;
                tree.play(action)?;
                reached += 1;
            }
            Ok(json!({
                "status":"FOUND","terminal":tree.is_terminal_node(),"chance":tree.is_chance_node(),
                "actions":tree.available_actions().iter().map(|a|format!("{a:?}")).collect::<Vec<_>>()
            }))
        })();
        for _ in 0..reached {
            tree.undo()?;
        }
        result.insert(label.clone(), output(check));
    }
    Ok(Value::Object(result))
}

fn d2_preflight(request: &Value, budget: u64) -> R<Value> {
    if request["operation"] != "d2_preflight" {
        return Err(fail("preflight sidecar accepts only d2_preflight"));
    }
    let (_, cards, config, _, _, _, requested) = resolve(&request["input"])?;
    let compression = requested.ok_or("preflight requires explicit compression")?;
    let worker_start_physical = available()?;
    let before_tree_commit = memory()?.2 as u64;
    let mut result = json!({
        "status":"BLOCKED","engine_commit":ENGINE,"probe_kind":"tree_only_no_solve_or_storage",
        "requested_precision":if compression {"int16"} else {"float32"},
        "worker_ceiling_bytes":budget,"worker_initial_available_bytes":worker_start_physical,
        "buffer_bytes":RAM_BUFFER,"cache_quota_bytes":QUOTA,"allocated_solver_storage":false,
        "estimate_32_bit_bytes":null,"estimate_16_bit_bytes":null,"actual_solve_peak_working_set_bytes":null,
        "actual_solve_peak_commit_bytes":null
    });
    if let Err(reason) = check_ram("before tree", 0, budget, before_tree_commit) {
        result["guard_error"] = json!(reason);
        return Ok(result);
    }
    let mut tree = ActionTree::new(config)?;
    result["abstract_nodes"] = d2_samples(&mut tree, &request["samples"])?;
    let game = PostFlopGame::with_config(cards, tree)?;
    let (normal, compressed) = game.memory_usage();
    let compressed_storage = normal.saturating_sub(compressed);
    let normal_storage = compressed_storage.saturating_mul(2);
    let sample_available = available()?;
    let (peak_ws, peak_commit, commit) = memory()?;
    let cap = std::env::var("PERSONAL_SOLVER_ALLOCATION_CAP_BYTES").ok()
        .and_then(|v| v.parse::<u64>().ok());
    let effective = sample_available.min(budget.saturating_sub(commit as u64)).min(cap.unwrap_or(u64::MAX));
    let additional = if compression { compressed_storage } else { normal_storage };
    result["sample_available_physical_bytes"] = json!(sample_available);
    result["sample_effective_budget_bytes"] = json!(effective);
    result["allocation_cap_override_bytes"] = json!(cap);
    result["tree_current_commit_bytes"] = json!(commit);
    result["tree_only_peak_working_set_bytes"] = json!(peak_ws);
    result["tree_only_peak_commit_bytes"] = json!(peak_commit);
    result["tree_nodes"] = json!(game.benchmark_node_count());
    result["estimate_32_bit_bytes"] = json!(normal);
    result["estimate_16_bit_bytes"] = json!(compressed);
    result["additional_float32_storage_bytes"] = json!(normal_storage);
    result["additional_int16_storage_bytes"] = json!(compressed_storage);
    match check_ram("before storage allocation", additional, budget, commit as u64) {
        Ok(()) => result["status"] = json!("ADMITTED"),
        Err(reason) => result["guard_error"] = json!(reason),
    }
    Ok(result)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let worker_mode = args.get(1).is_some_and(|arg| arg == "--worker");
    let result = if worker_mode {
        (|| -> R<Value> {
            let mut raw = String::new();
            io::stdin().take(16 * MIB).read_to_string(&mut raw).map_err(err)?;
            let request: Value = serde_json::from_str(&raw).map_err(err)?;
            let budget = args.get(2).ok_or("missing worker budget")?.parse::<u64>().map_err(err)?;
            d2_preflight(&request, budget)
        })()
    } else {
        (|| -> R<Value> {
            if args.len() != 3 || args[1] != "--preflight" {
                return Err(fail("usage: d2_preflight --preflight request.json"));
            }
            let request = read(Path::new(&args[2]))?;
            if request["operation"] != "d2_preflight" {
                return Err(fail("preflight sidecar accepts only d2_preflight"));
            }
            supervise(&request)
        })()
    };
    let value = output(result);
    println!("{}", value);
    if !worker_mode && value["status"] == "ERROR" {
        std::process::exit(1);
    }
}
