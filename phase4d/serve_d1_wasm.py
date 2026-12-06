"""Serve only the user-selected WASM build directory on loopback with thread headers."""
import argparse
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


class IsolatedHandler(SimpleHTTPRequestHandler):
    def end_headers(self):
        self.send_header("Cross-Origin-Opener-Policy", "same-origin")
        self.send_header("Cross-Origin-Embedder-Policy", "require-corp")
        super().end_headers()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--directory", required=True, type=Path)
    parser.add_argument("--port", type=int, default=8765)
    args = parser.parse_args()
    directory = args.directory.resolve(strict=True)
    if not all((directory / name).is_file() for name in ("index.html", "wasm_build.json", "wasm_plans.json")):
        parser.error("Choose the prepared synthetic WASM directory")
    with ThreadingHTTPServer(("127.0.0.1", args.port), partial(IsolatedHandler, directory=directory)) as server:
        print(f"http://127.0.0.1:{args.port}/")
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass
