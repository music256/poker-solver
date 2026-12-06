# Phase 4A implementation report

## Baseline

The GitHub comparison returned identical for `phase2-mcp` and `30caf478c8cdae8fd71efec360099cfb547c3d29`. Branch `phase4a-flop` starts at that commit. The engine checkout reported `9d1509fe5077d019825f833eed04b16d342dfda1`. This report belongs to the implementation commit containing it. Record the exact SHA and Windows job outcome from the associated GitHub Actions run.

## Implementation

- `phase1/personal-solver.rs` adds the native flop root, turn and river chance traversal, bounded batch queries, cooperative stop, measured progress, RAM checks and separate partial cache identities. The existing Job Object and watchdog remain active.
- `phase1/request.schema.json` and MCP tool definitions expose flop trees, compression and batch queries. The original cache format remains readable.
- `phase4a/` contains the small integration fixture, the benchmark fixture derived from the F03.1 report, and the MCP integration script.
- `.github/workflows/build-phase4a.yml` builds the Windows release, runs Phase 1 and Phase 2 regression coverage and adds a native Phase 4A integration gate. On success it uploads the executable with a checksum and corresponding source.
- `PHASE4A_LOCAL_TEST_GUIDE.md` documents isolated local testing.

## Evidence and limitations

- PASS — baseline GitHub comparison and pinned engine checkout.
- [Windows run 2](https://github.com/music256/poker-solver/actions/runs/47652524787) built the release executable. Phase 1 regression, original-cache MCP compatibility, 32-bit and 16-bit native traversal, and batch equality passed. The partial-query test caught a lifecycle classification issue. The query payload was valid and the job had incorrectly inherited the source solution's partial state. The follow-up changes the job state for successful reads to completed.
- The latest branch workflow run contains verification of that follow-up and the cleanup and safety checks.
- NOT RUN — Sandy Bridge laptop acceptance, full native F03.1 and numerical WASM parity. F01.5 exact ranges are missing from its report.
- NOT RUN — forced watchdog timeout and real Windows low-memory refusal. The worker crash test uses an externally terminated subprocess to exercise failure recovery.
- Pre-tree RAM protection uses an available RAM check and the Windows Job Object hard limit. The pinned engine reports concrete storage sizes after tree construction. Finalization has a 32 MiB safety buffer and remains under the hard cap.
- Progress reports each measurement's iteration. A stop can wait for an in-flight iteration or measurement. The native F03.1 result and its actual peak memory remain to be measured.
