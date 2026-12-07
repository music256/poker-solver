#!/usr/bin/env bash
set -euo pipefail

repo="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
destination="${1:-$repo/kaggle-dist}"
mkdir -p -- "$destination"
destination="$(cd -- "$destination" && pwd)"
engine="$(mktemp -d)"
trap 'rm -rf -- "$engine"' EXIT
engine_revision=9d1509fe5077d019825f833eed04b16d342dfda1
git init -q "$engine"
git -C "$engine" fetch --depth 1 https://github.com/b-inary/postflop-solver.git "$engine_revision"
git -C "$engine" checkout --detach FETCH_HEAD

cat >> "$engine/src/game/mod.rs" <<'RUST'

impl PostFlopGame {
    pub fn benchmark_node_count(&self) -> usize { self.node_arena.len() }
}
RUST
cp -- "$repo/phase1/personal-solver.rs" "$engine/examples/"
cp -r -- "$repo/phase1/range_manager" "$repo/phase1/hand_history" "$repo/phase1/linux_runtime" "$engine/examples/"
python3 - "$engine/Cargo.toml" <<'PY'
from pathlib import Path
import sys

manifest = Path(sys.argv[1])
source = manifest.read_text()
marker = "[dependencies]"
assert source.count(marker) == 1
source = source.replace('version = "2.0.0-rc.3"', 'version = "=2.0.0-rc.3"')
manifest.write_text(source.replace(marker, """[dependencies]
bincode_derive = "=2.0.0-rc.3"
serde = { version = "=1.0.229", features = ["derive"] }
serde_json = { version = "=1.0.140", features = ["float_roundtrip"] }
sha2 = "=0.10.8"
libc = "=0.2.172"
"""))
PY

export PERSONAL_SOLVER_LINUX_ARCH="$(uname -m)"
rustup toolchain install 1.85.1 --profile minimal
(
    cd -- "$engine"
    if [[ "${PERSONAL_SOLVER_PROFILE:-}" == heavy ]]; then
        [[ "$PERSONAL_SOLVER_LINUX_ARCH" == x86_64 ]] || { echo "Heavy build requires Linux x86_64" >&2; exit 1; }
        export RUSTFLAGS="-C target-cpu=x86-64-v3"
        unset CARGO_ENCODED_RUSTFLAGS
    fi
    cargo +1.85.1 generate-lockfile
    if [[ "${PERSONAL_SOLVER_RUN_RUST_TESTS:-}" == 1 ]]; then
        cargo +1.85.1 test --locked --release --no-default-features --features bincode,rayon --example personal-solver linux_runtime::ram::tests::
    fi
    cargo +1.85.1 build --locked --release --no-default-features --features bincode,rayon --example personal-solver
)
install -m 0755 "$engine/target/release/examples/personal-solver" "$destination/personal-solver"
install -m 0644 "$engine/Cargo.lock" "$destination/Cargo.lock"
