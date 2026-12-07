"""Check the published notebook registration without importing Kaggle Secrets."""
import ast
import json
from pathlib import Path
from types import SimpleNamespace

path = Path(__file__).resolve().parents[2] / "kaggle" / "bakdaeng_run.ipynb"
notebook = json.loads(path.read_text())
namespace = {"requests": SimpleNamespace(RequestException=OSError)}
for cell in notebook["cells"]:
    if cell["cell_type"] != "code":
        continue
    assert cell["outputs"] == [] and cell["execution_count"] is None
    source = "".join(cell["source"])
    compile(source, str(path), "exec")
    program = ast.parse(source)
    functions = [x for x in program.body if isinstance(x, ast.FunctionDef) and x.name == "register"]
    if functions:
        exec(compile(ast.Module(body=functions, type_ignores=[]), str(path), "exec"), namespace)
        call = next(x for x in ast.walk(program) if isinstance(x, ast.Call)
                    and isinstance(x.func, ast.Name) and x.func.id == "register")
        assert isinstance(call.args[3], ast.Name) and call.args[3].id == "public_origin"

endpoint = "https://gatekeeper.example.test/internal/register"
public = "https://synthetic-test.trycloudflare.com"
secret = "synthetic-only"

def post(url, **kw):
    assert url == endpoint and kw["json"] == {"backend_url": public}
    assert kw["headers"] == {"Authorization": "Bearer " + secret}
    assert kw["allow_redirects"] is False
    return SimpleNamespace(status_code=200)

namespace["register"](SimpleNamespace(post=post), endpoint, secret, public)
print("Kaggle runner → /internal/register: URL, JSON field and Bearer match.")
