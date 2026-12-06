// Dedicated Worker entry: the browser main thread must not enter the MT WASM engine.
if (!(self instanceof DedicatedWorkerGlobalScope)) {
  throw Error("D1 WASM must run inside a dedicated worker");
}
const deck = Array.from("23456789TJQKA").flatMap(rank => Array.from("cdhs", suit => rank + suit));
const card = text => {
  const id = deck.indexOf(text);
  if (id < 0) throw Error("Invalid card " + text);
  return id;
};
const combo = (a, b) => deck[Math.max(a, b)] + deck[Math.min(a, b)];
const decode = value => combo(value & 255, value >>> 8);
const pairIndex = (a, b) => Math.min(a, b) * (101 - Math.min(a, b)) / 2 + Math.max(a, b) - 1;

function rangeBuffer(weights) {
  const result = new Float32Array(1326);
  for (const [text, value] of Object.entries(weights)) {
    result[pairIndex(card(text.slice(0, 2)), card(text.slice(2)))] = Number(value);
  }
  return result;
}

function actionList(game) {
  const status = game.current_player();
  if (status === "chance" || status === "terminal") return [];
  return game.actions_after(new Uint32Array()).split("/").map(token => {
    const [name, amount] = token.split(":");
    if (name === "Allin") return "AllIn(" + amount + ")";
    if (name === "Bet" || name === "Raise") return name + "(" + amount + ")";
    return name;
  });
}

function chanceCards(game) {
  const mask = game.possible_cards();
  return deck.filter((_, id) => (mask & (1n << BigInt(id))) !== 0n);
}

function inspect(game, identity, path, privateCards) {
  const board = identity.board.slice();
  const indices = [];
  game.apply_history(new Uint32Array());
  for (const token of path) {
    let index;
    if (game.current_player() === "chance") {
      const next = board.length === 3 ? "turn" : "river";
      const selected = token.slice(-2);
      if (token !== next + ":" + selected || !chanceCards(game).includes(selected)) {
        throw Error("Illegal chance token: " + token);
      }
      board.push(selected);
      index = card(selected);
    } else {
      index = actionList(game).indexOf(token);
      if (index < 0) throw Error("Illegal decision token: " + token);
    }
    indices.push(index);
    game.apply_history(Uint32Array.from(indices));
  }
  const player = game.current_player();
  const bets = game.total_bet_amount(new Uint32Array());
  const node = {
    node_path: path, current_board: board, ev_baseline: identity.ev_baseline,
    pot_bb: (identity.pot_chips + bets[0] + bets[1]) / 100,
    effective_stack_bb: (identity.stack_chips - Math.max(...bets)) / 100,
    node_type: player === "terminal" || player === "chance" ? player : "decision",
  };
  if (player === "chance") node.possible_cards = chanceCards(game);
  if (node.node_type !== "decision") return node;

  const side = player === "oop" ? 0 : 1;
  const other = 1 - side;
  const n = privateCards.map(rows => rows.length);
  const packed = game.get_results();
  const noSupport = packed[2] !== 0;
  let cursor = 3;
  const read = length => {
    const result = Array.from(packed.slice(cursor, cursor + length));
    cursor += length;
    return result;
  };
  const pairs = () => n.map(read);
  const weights = pairs(), normalized = pairs();
  const equity = noSupport ? null : pairs();
  const ev = noSupport ? null : pairs();
  if (!noSupport) pairs(); // Upstream includes EQR before action-major data.
  const actions = actionList(game);
  const strategy = actions.map(() => read(n[side]));
  const actionValues = noSupport ? null : actions.map(() => read(n[side]));
  if (cursor !== packed.length) throw Error("Unexpected WASM get_results layout");
  const normalizedSum = noSupport ? 0 : normalized[side].reduce((a, b) => a + b, 0);
  const average = (values, unit) => normalizedSum
    ? normalized[side].reduce((sum, mass, i) => sum + mass * values[i], 0) / normalizedSum / unit
    : null;
  Object.assign(node, {
    current_player: player, available_actions: actions, range_ev_bb: average(ev?.[side], 100),
    range_equity: average(equity?.[side], 1), reach_status: "unavailable",
    opponent_support_kind: "wasm_raw_node_opponent_weights",
    opponent_support: Object.fromEntries(privateCards[other].map((key, i) => [key, weights[other][i]])
      .filter(([, weight]) => weight > 0)),
    combos: privateCards[side].map((key, i) => {
      const defined = !noSupport && normalized[side][i] > 0;
      const values = defined ? actionValues.map(action => action[i] / 100) : actions.map(() => null);
      return {
        combo: key, weight: weights[side][i], normalized_weight: noSupport ? 0 : normalized[side][i],
        equity: defined ? equity[side][i] : null, ev_bb: defined ? ev[side][i] / 100 : null,
        action_ev_bb: values, action_frequencies: strategy.map(action => defined ? action[i] : null),
        ev_loss_bb: values.map(v => defined ? Math.max(...values) - v : null),
      };
    }),
  });
  return node;
}

function initTree(game, cfg) {
  const s = (street, player) => [cfg.tree[street][player].bet.join(","), cfg.tree[street][player].raise.join(",")];
  const board = cfg.board.map(card);
  board.splice(0, 3, ...board.slice(0, 3).sort((a, b) => a - b));
  const error = game.init(
    rangeBuffer(cfg.ranges.oop), rangeBuffer(cfg.ranges.ip), Uint8Array.from(board),
    cfg.pot_chips, cfg.stack_chips, cfg.rake_rate, cfg.rake_cap_chips, false,
    ...s("flop", "oop"), ...s("turn", "oop"), "", ...s("river", "oop"), "",
    ...s("flop", "ip"), ...s("turn", "ip"), ...s("river", "ip"),
    cfg.tree.add_allin_threshold, cfg.tree.force_allin_threshold, cfg.tree.merging_threshold, "", "",
  );
  if (error) throw Error(error);
}

async function fetchData(name) {
  const response = await fetch(new URL(name, import.meta.url));
  if (!response.ok) throw Error("Cannot read " + name);
  return response;
}

let terminalSent = false;
function reply(payload) {
  if (terminalSent) return;
  self.postMessage(payload);
  terminalSent = true;
}

function reportError(error) {
  reply({type: "error", error: {
    name: error?.name ?? "Error",
    message: error?.message ?? String(error),
    stack: error?.stack ?? "",
  }});
}

async function withGame(threads, run) {
  if (!crossOriginIsolated) throw Error("Use the loopback D1 server with COOP/COEP enabled");
  const module = await import("./pkg/solver-mt/solver.js");
  let poolReady = false;
  let game;
  let failed = false;
  try {
    await module.default();
    await module.initThreadPool(threads);
    poolReady = true;
    game = module.GameManager.new();
    const version = game.d1_raw_export_version();
    if (version !== 1) throw Error("Build lacks the D1 raw export overlay");
    return await run(game, version);
  } catch (error) {
    failed = true;
    // Send the original stack before any WASM cleanup can fail or stall.
    reportError(error);
    throw error;
  } finally {
    const cleanupErrors = [];
    try { game?.free(); } catch (error) { cleanupErrors.push(error); }
    try {
      if (poolReady && module.exitThreadPool) await module.exitThreadPool();
    } catch (error) { cleanupErrors.push(error); }
    if (!failed && cleanupErrors.length) throw cleanupErrors[0];
  }
}

async function captureD1(label) {
  const plan = (await (await fetchData("wasm_plans.json")).json())[label];
  if (!plan) throw Error("Unknown D1 fixture");
  const build = await (await fetchData("wasm_build.json")).json();
  const wasmBytes = await (await fetchData("pkg/solver-mt/solver_bg.wasm")).arrayBuffer();
  const wasmHash = Array.from(new Uint8Array(await crypto.subtle.digest("SHA-256", wasmBytes)),
    b => b.toString(16).padStart(2, "0")).join("");
  const identity = structuredClone(plan.identity);
  if (build.engine_revision !== identity.engine_revision) throw Error("WASM engine revision differs from lock");
  return withGame(identity.threads, (game) => {
    const start = performance.now();
    initTree(game, identity);
    const memory_estimate_bytes = Number(game.memory_usage(false));
    game.allocate_memory(false);
    const history = [{iteration: 0, chips: game.exploitability()}];
    let iterations = 0;
    let reason = "MAX_ITERATIONS_REACHED";
    const target = Math.fround(identity.target_pct_pot * identity.pot_chips / 100);
    const expired = () => performance.now() - start >= 1000 * identity.time_limit_s;
    while (true) {
      if (history.at(-1).chips <= target) {
        reason = "TARGET_REACHED";
        break;
      }
      if (iterations >= identity.requested_iterations) break;
      if (expired()) {
        reason = "TIME_LIMIT_REACHED";
        break;
      }
      game.solve_step(iterations++);
      if (iterations % 10 === 0) history.push({iteration: iterations, chips: game.exploitability()});
    }
    if (history.at(-1).iteration !== iterations) history.push({iteration: iterations, chips: game.exploitability()});
    const runtime_s = (performance.now() - start) / 1000;
    const exploitability = history.at(-1).chips;
    game.finalize();
    const privateCards = [0, 1].map(side => Array.from(game.private_cards(side), decode));
    game.apply_history(new Uint32Array());
    const rootResult = game.get_results();
    let cursor = 3;
    for (const [i, side] of ["oop", "ip"].entries()) {
      identity.ranges[side] = Object.fromEntries(privateCards[i].map((key, j) => [key, rootResult[cursor + j]])
        .filter(([, weight]) => weight > 0));
      cursor += privateCards[i].length;
    }
    const paths = new Map();
    for (const path of Object.values(identity.sample_paths)) {
      for (let i = 0; i <= path.length; i++) {
        const prefix = path.slice(0, i);
        paths.set(JSON.stringify(prefix), prefix);
      }
    }
    const prefixes = new Map(Array.from(paths, ([key, path]) => [key, inspect(game, identity, path, privateCards)]));
    const nodes = Object.fromEntries(Object.entries(identity.sample_paths)
      .map(([name, path]) => [name, prefixes.get(JSON.stringify(path))]));
    return {
      schema: "d1-evidence-v1", fixture: label, implementation: "wasm", capture_format: "d1-browser-raw-v1",
      provenance: {engine_revision_evidence: build, runtime_build_evidence: {wasm_sha256: wasmHash},
        raw_export_evidence: "get_results f32 widened to f64 without rounding or weight truncation"},
      identity, input_sha256: plan.input_sha256, nodes, query_prefixes: Array.from(prefixes.values()), runtime_s,
      solve: {engine_commit: build.engine_revision, actual_compression: "float32", cache_hit: false,
        iterations, stop_reason: reason, exploitability_chips: exploitability, exploitability_bb: exploitability / 100,
        exploitability_pct_pot: 100 * exploitability / identity.pot_chips, convergence_history: history,
        target_reached: exploitability <= target, memory_estimate_bytes, peak_ram: null},
    };
  });
}

// Uses the same module, pool, GameManager and cleanup as capture; does not
// build a tree, allocate solver memory, start iterations, finalize or query.
async function initializeD1() {
  const plans = await (await fetchData("wasm_plans.json")).json();
  const threads = plans["small-flop"].identity.threads;
  return withGame(threads, (_game, version) => ({
    version, isolated: crossOriginIsolated, context: "dedicated-worker",
    threads, plans: Object.keys(plans).length,
    // A non-blocking probe of the wait instruction's context restriction.
    atomicsWait: Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 1, 0),
  }));
}

self.addEventListener("message", async ({data}) => {
  try {
    if (data?.type === "initialize") reply({type: "result", value: await initializeD1()});
    else if (data?.type === "capture") reply({type: "result", value: await captureD1(data.label)});
    else throw Error("Unknown D1 worker request");
  } catch (error) {
    reportError(error);
  } finally {
    self.close();
  }
}, {once: true});
