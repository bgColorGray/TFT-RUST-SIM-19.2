"""Resident input smoke test. Use only explicit *synthetic* boards."""
import json
import os
import subprocess
from pathlib import Path
from check_resident import send

cpus = ",".join(map(str, range(16, 32, 2)))
cmd = ["taskset", "-c", cpus, "bin/duel_pace", "serve", "specs/seven_synthetic.json", "8", cpus]
env = dict(os.environ, TFT_DATA=str(Path("src/data").resolve()),
           LD_PRELOAD="/usr/lib/x86_64-linux-gnu/libjemalloc.so.2")
spec = json.loads(Path("specs/seven_synthetic.json").read_text())
assert spec["scenario_only"]
with subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env=env) as p:
    assert json.loads(p.stdout.readline())["ready"]
    for k, v in [("home_items_complete", [False]*7), ("home_augments", None),
                 ("away_gold", None), ("home_health", None)]:
        assert "error" in send(p, spec={**spec, k:v}, games=100, op="curve")
    groups = {}
    for label, a, b, hp in [("base", [], [], 100), ("home", ["DA_GroupHugII"], [], 100),
                            ("away", [], ["DA_GroupHugII"], 100),
                            ("low", [], [], 30), ("comeback", ["DA_ComebackStory"], [], 30),
                            ("again", [], [], 100)]:
        current = dict(spec, home_augments=a, away_augments=b, home_health=hp)
        row = send(p, op="eval", spec=current, seeds=32, seed_base=1003007)
        groups[label] = [row["win"],row["margin"]]
    assert groups["base"] == groups["again"]
    assert groups["base"] != groups["home"] and groups["base"] != groups["away"]
    assert groups["low"] != groups["comeback"]
    print(json.dumps(groups), flush=True)
    p.stdin.close()
    assert p.wait(timeout=10)==0
