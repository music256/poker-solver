# Personal Solver Phase 2 — local STDIO MCP

Windows x64 / Sandy Bridge, Rust, native executable. Use only for offline study after play.

## Codex setup
1. Extract the entire ZIP into a new folder. Keep Phase 1 intact.
2. Settings > Plugins > MCPs > Add > Add MCP server.
3. Name: personal-solver; Type: STDIO.
4. Command to launch: full path to personal-solver.exe (without surrounding quotes).
5. Arguments: exactly one item, --mcp.
6. Leave environment, passthrough and working directory blank. Save.
7. Start a new Codex conversation with This computer selected.

Cache is the same as Phase 1: %LOCALAPPDATA%\PersonalSolver\cache.
Do not delete or move it. No PowerShell wrapper, API key or cloud service needed.

## Three tools
- manage_solutions: action=list returns existing solution IDs. Read only unless explicitly requested. job_status polls by job_id; job_cancel requests cancellation. status/cancel control the shared CLI worker.
- query_solution: solution_id plus node_path, optional combo and pagination. Returns job_id; poll manage_solutions with action=job_status and the returned job_id. Root: []. Turn check-check then river Ah: ["Check","Check","river:Ah"]. Use exact available_actions.
- solve_spot: same resolved input as Phase 1 JSON's input object. Returns job_id immediately; poll job_status until COMPLETED or ERROR/CANCELLED. One active worker; no need to keep a request open during a large solve.

A COMPLETED job can contain TARGET_NOT_REACHED. Never interpret this as convergence. Results use engine chips in action tokens (100=1bb), EV BB with decision_point_fold_zero baseline, frequencies 0..1. Undefined values are null.

## Acceptance
Read existing Phase 1 cache via list, query root and Ah branch from the cached Turn solution. Do not invoke solve_spot during that test. Check output is actual tool data. Then test a new solve separately. CLI remains compatible; RUN_BENCHMARK.cmd writes REPORT_PHASE1.txt.

STDOUT is newline-delimited JSON-RPC only, diagnostics STDERR. Legacy MCP handshake revisions through 2025-11-25 supported; Codex actual compatibility and nested Windows Job Objects must be verified on the target machine. If the guard cannot be installed, the program fails closed.

Unsigned executable: download only your own GitHub Actions artifact. SHA256.txt contains EXE hash. Source and license included. No independent Strategy/EV/Rake correctness claim until Phase 3.
