import json, os, pathlib, subprocess, queue, threading, time
exe = pathlib.Path("dist/personal-solver.exe").resolve()
os.environ["LOCALAPPDATA"] = str(pathlib.Path(os.environ["RUNNER_TEMP"]) / ("phase1-ci-"+os.environ["GITHUB_RUN_ID"]+"-"+os.environ["GITHUB_RUN_ATTEMPT"]))
# Phase 1 regression stage has already populated this exact cache.
p = subprocess.Popen([str(exe),"--mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=None, text=True, encoding="utf-8", bufsize=1)
q=queue.Queue()
def reader():
    for line in p.stdout:
        try: q.put(json.loads(line))
        except Exception: q.put(RuntimeError("Non-protocol stdout: "+line))
    q.put(EOFError("STDOUT closed"))
threading.Thread(target=reader,daemon=True).start()
seq=0
def send(method, params=None, notify=False):
    global seq
    seq+=1
    req={"jsonrpc":"2.0","method":method}
    if params is not None: req["params"]=params
    if not notify: req["id"]=seq
    p.stdin.write(json.dumps(req,ensure_ascii=False)+"\n")
    p.stdin.flush()
    if notify:return
    r=q.get(timeout=20)
    if isinstance(r,Exception):raise r
    assert r["jsonrpc"]=="2.0" and r["id"]==seq,r
    assert "error" not in r,r
    return r["result"]
def call(name,args,allow_error=False):
    r=send("tools/call",{"name":name,"arguments":args})
    v=json.loads(r["content"][0]["text"])
    if not allow_error: assert not r["isError"],v
    return v
def poll(jid, timeout=60, allow_error=False):
    deadline=time.monotonic()+timeout
    while time.monotonic()<deadline:
        v=call("manage_solutions",{"action":"job_status","job_id":jid},allow_error=True)
        if v["status"] not in ("RUNNING","CANCEL_REQUESTED"):
            if not allow_error: assert v["status"]=="COMPLETED",v
            return v
        time.sleep(.05)
    raise TimeoutError(jid)
def query(sid,path):
    v=call("query_solution",{"solution_id":sid,"node_path":path,"limit":20})
    return poll(v["job_id"])["result"]
try:
    init=send("initialize",{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"ci","version":"1"}})
    assert init["protocolVersion"]=="2025-11-25" and init["serverInfo"]["version"]=="0.3.0"
    send("notifications/initialized",notify=True)
    assert send("ping")=={}
    tools=send("tools/list")["tools"]
    assert {"solve_spot","query_solution","manage_solutions","list_ranges","prepare_spot"} <= {t["name"] for t in tools}
    listing=call("manage_solutions",{"action":"list"})
    turn="10d1b52e3deb48e153feff64327461347f79557985e568ece553d4229003823d"
    river="987e32206a8e763268b54fdbd8512ba420358396a85c2ac160ea0f7d1b905fd7"
    assert {turn,river} <= {x["solution_id"] for x in listing["solutions"]},listing
    def verify_node(v):
        assert v["node_type"]=="decision" and v["ev_baseline"]=="decision_point_fold_zero",v
        rows=[x for x in v["combos"] if x["normalized_weight"]>0]
        assert rows
        for row in rows:
            assert abs(sum(row["action_frequencies"])-1)<1e-4
            assert all(isinstance(e,(float,int)) for e in row["action_ev_bb"])
            assert 0<=row["equity"]<=1.00001
    root=query(turn,[])
    verify_node(root)
    chance=query(turn,["Check","Check"])
    assert "Ah" in chance["possible_cards"],chance
    leaf=query(turn,["Check","Check","river:Ah"])
    verify_node(leaf)
    assert "Ah" in leaf["current_board"] and len(leaf["current_board"])==5
    fixture=json.loads(pathlib.Path("phase1/turn.json").read_text())["input"]
    started=call("solve_spot",fixture)
    assert send("ping")=={}
    solved=poll(started["job_id"])["result"]
    assert solved["cache_hit"] and solved["solution_id"]==turn
    # New solve rather than cache hit
    fixture["starting_pot_bb"]=37
    started=call("solve_spot",fixture)
    solved=poll(started["job_id"])["result"]
    assert not solved["cache_hit"] and solved["solution_id"]!=turn and solved["target_reached"]
    fixture["settings"]["target_pct_pot"]=0.000001
    fixture["settings"]["max_iterations"]=100000
    started=call("solve_spot",fixture)
    jid=started["job_id"]
    call("manage_solutions",{"action":"job_cancel","job_id":jid})
    cancelled=poll(jid,allow_error=True)
    assert cancelled["status"]=="CANCELLED",cancelled
    assert send("ping")=={}
    bad=call("query_solution",{"solution_id":"bad","node_path":[]},allow_error=True)
    assert bad["status"]=="ERROR"
    print("MCP PASS: 5 tools, phase1 cache IDs, turn root and Ah river, strategy/EV/equity, async cache hit/new solve, cancellation, protocol-only stdout")
finally:
    p.stdin.close()
    try: p.wait(timeout=15)
    except subprocess.TimeoutExpired:
        p.kill()
        raise
    assert p.returncode==0,p.returncode
