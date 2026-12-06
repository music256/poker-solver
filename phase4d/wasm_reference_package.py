"""Stage and verify a synthetic D1 reference ZIP. Never archive the workspace itself."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import zipfile

HERE = Path(__file__).resolve().parent
ARCHIVE = "Phase4D-D1-WASM-Reference.zip"
STATIC = ("index.html", "capture_d1_wasm.mjs", "d1_worker_client.mjs", "serve_d1_wasm.py")
REQUIRED = {"solver.js", "solver_bg.wasm"}
OPTIONAL = {"solver.d.ts", "solver_bg.wasm.d.ts", "README.md", "package.json", ".gitignore",
            "LICENSE", "LICENSE-APACHE", "LICENSE-MIT"}
WORKER = re.compile(r"snippets/solver-[0-9a-f]+/workerHelpers\.js")
NOTICE_FILE = re.compile(r"(?:licen[cs]e|copying|notice)(?:[._-][\w.-]+)?", re.I)
SAFE_CRATE = re.compile(r"[\w-]+@[0-9][\w.+-]*")


def sha(data):
    return hashlib.sha256(data).hexdigest()


def file_paths(root):
    if not root.is_dir() or root.is_symlink():
        raise ValueError(f"Invalid root: {root}")
    result = set()
    for p in root.rglob("*"):
        if p.is_symlink() or not (p.is_file() or p.is_dir()):
            raise ValueError(f"Unexpected filesystem object: {p.relative_to(root)}")
        if p.is_file():
            result.add(p.relative_to(root).as_posix())
    return result


def copy(source, dest):
    if not source.is_file() or source.is_symlink():
        raise ValueError(f"Invalid source: {source.name}")
    dest.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(source, dest)


def notices(work, site):
    root = site / "licenses"
    copy(work / "upstream/LICENSE", root / "WASM-Postflop-AGPL.txt")
    copy(work / "engine/LICENSE", root / "Postflop-Solver-AGPL.txt")
    copy(HERE.parent / "LICENSE", root / "D1-Tools-AGPL.txt")
    copy(Path("/usr/share/common-licenses/Apache-2.0"), root / "Worker-Apache-2.0.txt")
    metadata = json.loads((work / "cargo-metadata.json").read_text())
    entries = []
    for package in metadata["packages"]:
        source = package["source"]
        if source is None:
            if package["name"] != "solver":
                raise ValueError("Unexpected path dependency")
            continue
        if source == "git+https://github.com/b-inary/postflop-solver#" + os.environ["SOLVER_ENGINE"]:
            continue
        if source != "registry+https://github.com/rust-lang/crates.io-index":
            raise ValueError(f"Unexpected public dependency source: {source}")
        key = package["name"] + "@" + package["version"]
        if not SAFE_CRATE.fullmatch(key):
            raise ValueError(f"Invalid package name/version: {key}")
        manifest = Path(package["manifest_path"])
        cargo_home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")).resolve()
        if not manifest.resolve().is_relative_to(cargo_home / "registry/src"):
            raise ValueError(f"Registry package outside Cargo registry: {key}")
        entries.append(f"{key}: {package['license'] or package['license_file'] or 'see crate'}")
        for license_file in sorted(manifest.parent.iterdir()):
            if license_file.is_file() and NOTICE_FILE.fullmatch(license_file.name):
                copy(license_file, root / "crates" / key / license_file.name)
    text = [
        "D1 synthetic reference; see license texts in this directory.",
        "WASM Postflop and Postflop Solver: Wataru Inariba, AGPL-3.0-or-later.",
        "workerHelpers.js: Google Inc. 2022, Apache-2.0; original notice preserved.",
        "Bundled worker uses an explicit browser ESM path instead of the bundler-only directory import.",
        "Corresponding source and build recipe (immutable commits):",
        "https://github.com/b-inary/wasm-postflop/tree/" + os.environ["WASM_UPSTREAM"],
        "https://github.com/b-inary/postflop-solver/tree/" + os.environ["SOLVER_ENGINE"],
        f"https://github.com/{os.environ['GITHUB_REPOSITORY']}/tree/{os.environ['GITHUB_SHA']}",
        "Build recipe: .github/workflows/build-phase4d-wasm-reference.yml.",
        "Frozen upstream Cargo.lock identifies exact dependency sources; no cargo update.",
        "",
        "Locked registry dependencies:",
        *sorted(entries),
    ]
    (root / "NOTICE.txt").write_text("\n".join(text) + "\n", encoding="utf-8")
    return {"licenses/" + path for path in file_paths(root)}


def stage(work):
    site, generated = work / "site", work / "generated"
    plans = {"wasm_plans.json", "wasm_build.json"}
    if file_paths(site) != plans:
        raise ValueError("Unexpected overlay outputs")
    output = file_paths(generated)
    workers = {p for p in output if WORKER.fullmatch(p)}
    if len(workers) != 1 or not REQUIRED <= output or output - REQUIRED - OPTIONAL - workers:
        raise ValueError(f"Generated outputs outside WASM allowlist: {sorted(output)}")
    for file in STATIC:
        copy(HERE / file, site / file)
    for file in REQUIRED | workers:
        copy(generated / file, site / "pkg/solver-mt" / file)
    pkg = site / "pkg/solver-mt"
    worker = pkg / next(iter(workers))
    source = worker.read_text(encoding="utf-8")
    if source.count('import("../..")') != 1:
        raise ValueError("Unexpected browser worker import; refusing to guess a path")
    worker.write_text(source.replace('import("../..")', 'import("../../solver.js")'), encoding="utf-8")
    wasm = (pkg / "solver_bg.wasm").read_bytes()
    if wasm[:8] != b"\x00asm\x01\x00\x00\x00" or len(wasm) < 1024:
        raise ValueError("Not a valid nontrivial WASM v1 binary")
    module = (pkg / "solver.js").read_text(encoding="utf-8")
    for item in ("d1_raw_export_version", "./" + next(iter(workers)), "solver_bg.wasm"):
        if item not in module:
            raise ValueError(f"Missing WASM binding or runtime path: {item}")
    build = json.loads((site / "wasm_build.json").read_text())
    expected = {"engine_revision": "SOLVER_ENGINE", "upstream_revision": "WASM_UPSTREAM",
                "cargo_lock_sha256": "CARGO_LOCK_SHA256"}
    if any(build.get(key) != os.environ[env] for key, env in expected.items()):
        raise ValueError("Overlay provenance does not match pins")
    build.update({
        "wasm_sha256": sha(wasm),
        "raw_export_version": 1,
        "fixture_source_sha256": sha((HERE / "fixtures.json").read_bytes()),
        "d1_implementation_commit": os.environ["D1_COMMIT"],
        "workflow_commit": os.environ["GITHUB_SHA"],
        "build_target": "wasm32-unknown-unknown",
        "wasm_bindgen": "0.2.87",
        "toolchain": (work / "toolchain.txt").read_text().splitlines(),
        "build_flags": "--target web --release . -- --locked",
        "browser_worker_import": "../../solver.js",
    })
    (site / "wasm_build.json").write_text(json.dumps(build, indent=2) + "\n", encoding="utf-8")
    license_paths = notices(work, site)
    allowed = set(STATIC) | plans | license_paths | {"pkg/solver-mt/" + x for x in REQUIRED | workers}
    if file_paths(site) != allowed:
        raise ValueError("WASM staging allowlist mismatch")
    (work / "approved-paths.json").write_text(json.dumps(sorted(allowed)), encoding="utf-8")


def pack(work):
    site = work / "site"
    allowlist = json.loads((work / "approved-paths.json").read_text())
    if set(allowlist) != file_paths(site):
        raise ValueError("Unexpected files after smoke test")
    sums = "".join(f"{sha((site / name).read_bytes())}  {name}\n" for name in allowlist)
    dest = work / "upload"
    dest.mkdir()
    path = dest / ARCHIVE
    with zipfile.ZipFile(path, "x", compression=zipfile.ZIP_DEFLATED) as archive:
        for name in allowlist:
            archive.write(site / name, name)
        archive.writestr("SHA256SUMS.txt", sums)
    with zipfile.ZipFile(path) as archive:
        if archive.namelist() != allowlist + ["SHA256SUMS.txt"] or archive.testzip() is not None:
            raise ValueError("ZIP structure or CRC mismatch")
        for line in archive.read("SHA256SUMS.txt").decode().splitlines():
            digest, name = line.split("  ", 1)
            if sha(archive.read(name)) != digest:
                raise ValueError(f"ZIP data mismatch: {name}")
    print(f"{path.name}: {len(allowlist)} allowlisted files + checksums, {path.stat().st_size} bytes")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("stage", "zip"))
    parser.add_argument("work", type=Path)
    args = parser.parse_args()
    {"stage": stage, "zip": pack}[args.action](args.work)
