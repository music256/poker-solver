"""Export the MCP schemas advertised by a specific Windows build."""
import json
import os
from pathlib import Path
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "phase4b"))
from mcp_test_client import McpClient


if __name__ == "__main__":
    executable = Path(sys.argv[1]).resolve(strict=True)
    with TemporaryDirectory(prefix="phase4c-schema-") as root:
        with McpClient(executable, dict(os.environ, LOCALAPPDATA=root)) as client:
            schemas = client.send("tools/list")
    assert {tool["name"] for tool in schemas["tools"]} == {
        "parse_hand_history", "list_ranges", "prepare_spot",
        "solve_spot", "query_solution", "manage_solutions",
    }
    print(json.dumps(schemas, indent=2))
