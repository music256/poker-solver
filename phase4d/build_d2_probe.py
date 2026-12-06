"""Generate the separate tree-only executable source, leaving Native/MCP untouched."""
import argparse
from pathlib import Path

HERE = Path(__file__).resolve().parent


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--native-source", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    source = args.native_source.read_text(encoding="utf-8-sig")
    before, marker, after = source.partition("fn main(){")
    if not marker or "fn main()" in after:
        parser.error("Expected one Native main entry point")
    if "fn check_ram(" not in source or "fn supervise_cancel(" not in source:
        parser.error("Missing Native worker guard")
    probe = (HERE / "d2_preflight.rs").read_text(encoding="utf-8")
    generated = "#![allow(dead_code)]\n" + before + "fn native_entry_not_used(){" + after + "\n" + probe
    args.output.write_text(generated, encoding="utf-8")


if __name__ == "__main__":
    main()
