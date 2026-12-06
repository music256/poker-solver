"""Prepare the raw-export overlay for an isolated copy of upstream WASM Postflop."""
import argparse
from pathlib import Path
import re
import subprocess

from d1_common import HERE, file_hash, hash_json, load_json, lock, save_json

UPSTREAM = "97360db7644329b1c23a7adf06e9aa59406e4d4b"


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--upstream", type=Path, required=True)
    p.add_argument("--serve-dir", type=Path, required=True)
    args = p.parse_args()
    book = load_json(HERE / "fixtures.json")
    src = args.upstream / "rust/solver-src/lib.rs"
    lockfile = args.upstream / "rust/solver-mt/Cargo.lock"
    revision = book["engine_revision"]
    lock_text = lockfile.read_text(encoding="utf-8")
    source_row = r'source = "git\+https://github\.com/b-inary/postflop-solver(?:\?[^#"]+)?#' + revision + r'"'
    if not re.search(source_row, lock_text):
        p.error("solver-mt Cargo.lock must pin the engine revision in fixtures.json")
    upstream_revision = subprocess.check_output(
        ["git", "-C", str(args.upstream), "rev-parse", "HEAD"], text=True).strip()
    if upstream_revision != UPSTREAM:
        p.error("Use the upstream commit pinned in the WASM reference guide")
    contents = src.read_text(encoding="utf-8")
    signature = "    pub fn get_results(&mut self) -> Box<[f64]> {"
    end_signature = "    pub fn get_chance_reports("
    if "pub fn d1_raw_export_version(" not in contents:
        start = contents.index(signature)
        end = contents.index(end_signature, start)
        raw = contents[start:end]
        if raw.count("if w < 0.0005 { 0.0 } else { w }") != 1 or raw.count("round_iter(") != 12:
            p.error("Unexpected upstream get_results layout; review before patching")
        raw = raw.replace("if w < 0.0005 { 0.0 } else { w }", "w")
        raw = raw.replace("round_iter(", "d1_unrounded(")
        marker = '    pub fn d1_raw_export_version(&self) -> u32 { 1 }\n\n'
        contents = contents[:start] + marker + raw + contents[end:]
        helper = "\nfn d1_unrounded<'a>(iter: impl Iterator<Item = &'a f32> + 'a) -> impl Iterator<Item = f64> + 'a {\n    iter.map(|&x| f64::from(x))\n}\n"
        src.write_text(contents + helper, encoding="utf-8")
    args.serve_dir.mkdir(parents=True, exist_ok=True)
    plans = {}
    for name, case in book["fixtures"].items():
        plans[name] = {"identity": lock(book, case), "input_sha256": hash_json(case["input"])}
    save_json(args.serve_dir / "wasm_plans.json", plans)
    save_json(args.serve_dir / "wasm_build.json", {
        "engine_revision": revision, "upstream_revision": upstream_revision,
        "cargo_lock_sha256": file_hash(lockfile), "export_overlay_sha256": file_hash(src),
    })
    print("Raw export overlay prepared. Build upstream solver-mt with --locked before collecting.")


if __name__ == "__main__":
    main()
