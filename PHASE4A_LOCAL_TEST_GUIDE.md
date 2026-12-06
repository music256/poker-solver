# Phase 4A local test guide

Use the Windows x64 artifact from the Phase 4A workflow on the same commit. Extract it to a new folder and open PowerShell there. The build uses Rust 1.85.1, the pinned postflop-solver 0.1.0 commit, Sandy Bridge code generation and a static CRT.

```powershell
$phase4aData = Join-Path $PWD 'local-data-phase4a'
New-Item -ItemType Directory -Force $phase4aData | Out-Null
$env:LOCALAPPDATA = $phase4aData
.\personal-solver.exe --cli .\flop-small.json
```

Use the same LOCALAPPDATA in the MCP client's process environment and launch the extracted executable with `--mcp`. Pass the `input` object from a fixture as the arguments to `solve_spot`. Poll `manage_solutions` with `{"action":"job_status","job_id":"<id>"}`. To stop and retain the measured strategy, call `job_stop` with the same ID. To discard the in-progress work, call `job_cancel`.

The soft time limit covers tree construction through the iteration loop. After reaching a safe iteration boundary the worker may take additional time to measure exploitability and finalize. The hard watchdog gives up to 60 seconds of extra time. The Phase 4A cache has a 4 GiB quota to accommodate larger serialized flop games. The late-stage measurements are in the result. The MCP `status` field preserves the legacy poll protocol and `job_state` distinguishes queued, running, stopping, completed, partial, cancelled and failed.

For a batch query use the solution ID and `nodes` with one to eight objects that each contain `node_path` and optionally `combo`. Use `["Check","Check","turn:2s","Check","Check","river:3s"]` on the small fixture. The query uses 100 chips per bb and the `decision_point_fold_zero` convention. Range weights and normalized conditional weights are engine values. Joint reach is unavailable.

Run the bounded MCP checks from a repository checkout with Python and the extracted executable.

```powershell
$env:PERSONAL_SOLVER_EXE = 'C:\path\to\phase4a\personal-solver.exe'
python .\phase4a\test-flop.py
```

The integration test temporarily tightens the allocation and watchdog ceilings through `PERSONAL_SOLVER_ALLOCATION_CAP_BYTES` and `PERSONAL_SOLVER_WATCHDOG_CAP_S`. These settings may only reduce the applicable limits.

For the F03.1 laptop benchmark use `flop-f03.1.json` in the isolated test folder. To match the WASM observation, request a graceful stop from MCP near iteration 370 and record the actual stopping iteration, exploitability, estimates, elapsed time and Windows peak memory. F03.1's observed final exploitability was 2.46 chips (0.38% of the pot), above the 0.30% target. For a comparison at comparable precision and iteration count, start with a 0.10 percentage point tolerance on exploitability and a 0.10 bb tolerance for high-reach action EVs. Mixed frequencies and timing are diagnostic. The F01.5 report omits exact starting ranges, which are necessary to reproduce that benchmark.
