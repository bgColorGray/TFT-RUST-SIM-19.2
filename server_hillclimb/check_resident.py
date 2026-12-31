"""Linux integration check. Run in the server work directory after building duel_warm."""
import argparse
import json
import os
import subprocess
import time
from pathlib import Path
from statistics import mean

from validate_bilateral import coords, heldout, signature


def cases():
    # Synthetic boards of affordable units, not snapshots of played games.
    meta = json.loads(Path("unit_meta.json").read_text())
    for size, (stage, rnd) in enumerate([(2, 1), (2, 3), (2, 5), (3, 2), (4, 1)], 3):
        spec = {"stage": stage, "round": rnd, "carry_idx": [1], "tank_idx": [0], "away_main_carry": 1}
        for side, roster in [
            ("home", ["Sett", "Varus", "Kayn", "Jax", "Lucian", "Braum", "Swain"]),
            ("away", ["Kennen", "Gnar", "Olaf", "Camille", "Lux", "Amumu", "Galio"])
        ]:
            cells = [(3, 3), (0, 5), (3, 2), (2, 4), (0, 1), (3, 4), (2, 2)]
            board = []
            for i, name in enumerate(roster[:size]):
                items = []
                if i == 1 and size >= 4:
                    items.append("DA_GuinsoosRageblade" if side == "home" else "DA_InfinityEdge")
                if i == 0 and size >= 6:
                    items.append("DA_GargoyleStoneplate")
                board.append([f"DA_{name}19", 2 if i < size - 3 else 1, *cells[i], items])
            spec[side] = board
            spec[side + "_meta"] = [meta[u[0]] for u in board]
        yield str(size), spec
    yield "8v9", json.loads(Path("specs/yasuo_vs_jhin.json").read_text())


def check_pos(p, n):
    assert len(p) == len(set(map(tuple, p))) == n
    assert all(0 <= r < 4 and 0 <= c < 7 for r, c in p)


def send(proc, **kw):
    t = time.perf_counter()
    proc.stdin.write(json.dumps(kw) + "\n")
    proc.stdin.flush()
    line = proc.stdout.readline()
    if not line:
        raise RuntimeError("resident process terminated")
    r = json.loads(line)
    r["client_ms"] = round(1000 * (time.perf_counter() - t), 3)
    r["rss_kib"] = int(Path(f"/proc/{proc.pid}/status").read_text().split("VmRSS:")[1].split()[0])
    return r


def runtime(args):
    cpu = ",".join(str(i) for i in range(16, 16 + 2*args.threads, 2))
    env = dict(os.environ, TFT_DATA=str(Path("src/data").resolve()),
               LD_PRELOAD="/usr/lib/x86_64-linux-gnu/libjemalloc.so.2",
               MALLOC_CONF="dirty_decay_ms:5000,muzzy_decay_ms:5000,narenas:64,thp:always")
    return cpu, env


def run(args):
    out = args.out
    out.mkdir(parents=True, exist_ok=False)
    cpu, env = runtime(args)
    cmd = ["taskset", "-c", cpu, str(args.bin)]
    summary = {}
    with subprocess.Popen(cmd + ["serve", "specs/yasuo_vs_jhin.json", str(args.threads), cpu],
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env=env) as proc:
        summary["ready"] = json.loads(proc.stdout.readline())
        print(summary["ready"], flush=True)
        assert summary["ready"]["ready"]
        assert "error" in send(proc, spec={})
        for label, spec in cases():
            path = out / f"{label}.json"
            path.write_text(json.dumps(spec))
            assert "error" in send(proc, spec=dict(spec, stage=2, round=4))
            result = send(proc, spec=spec, id=label, seconds=10)
            assert result["id"] == label and result["verified"] and result["final_reranked"]
            assert result["client_ms"] <= 10000
            assert (result["stage"], result["round"]) == (spec["stage"], spec["round"])
            assert result["levels"] == [len(spec["home"]), len(spec["away"])]
            for key in ("best_pos_list_robust", "best_pos_list_fixed", "tested_opponents"):
                for p in result[key]:
                    check_pos(p, len(spec["away" if key == "tested_opponents" else "home"]))
            assert result["paired_games"] == result["trace"][-1]["used"]
            (out / f"{label}_search.json").write_text(json.dumps(result))
            row = {k: result[k] for k in ("levels", "stage", "round", "startup_sec", "client_ms",
                   "rss_kib", "paired_games", "generations", "home_archive_size", "final_reranked")}
            summary[label] = row
            print(label, row, flush=True)
        # Switch back after several board changes and compare with isolated processes.
        for label, spec in cases():
            path = out / f"{label}.json"
            best = json.loads((out / f"{label}_search.json").read_text())["best_pos_list"][0]
            base = [u[2:4] for u in spec["home"]]
            positions = [base, best]
            pfile = out / f"{label}_positions.json"
            afile = out / f"{label}_away.json"
            fxfile = out / f"{label}_cold.json"
            pfile.write_text(json.dumps(positions))
            afile.write_text(json.dumps([spec["away"]]))
            wins = []
            for p in positions:
                board = [u[:2] + cell + u[4:] for u, cell in zip(spec["home"], p)]
                r = send(proc, op="eval", spec=dict(spec, home=board), seeds=64, seed_base=999999937)
                wins.append(r["win"])
            subprocess.run(cmd + ["evalpos", path, pfile, afile, "64", "999999937",
                           str(args.threads), fxfile, cpu], env=env, check=True, timeout=90)
            cold = [r["per_board_wr"][0] for r in json.loads(fxfile.read_text())]
            print("check", label, wins, cold, flush=True)
            summary[label].update(resident=wins, isolated=cold)
            (out / "summary.json").write_text(json.dumps(summary, indent=2))
            assert wins == cold
        proc.stdin.close()
        assert proc.wait(timeout=15) == 0


def check_moved(args):
    out = args.out
    summary = json.loads((out / "summary.json").read_text())
    cpu, env = runtime(args)
    for label, spec in cases():
        search = json.loads((out / f"{label}_search.json").read_text())
        excluded = {signature(p, len(spec["away"])) for p in search["tested_opponents"]}
        hv = heldout(spec, excluded)
        assert not {signature(coords(b), len(spec["away"])) for b in hv} & excluded
        afile = out / f"{label}_moves.json"
        outfile = out / f"{label}_results.json"
        afile.write_text(json.dumps(hv))
        subprocess.run(["taskset", "-c", cpu, args.bin, "evalpos", out / f"{label}.json",
                        out / f"{label}_positions.json", afile, "30", "555777999",
                        str(args.threads), outfile, cpu], env=env, check=True, timeout=180)
        moved = [mean(r["per_board_wr"]) for r in json.loads(outfile.read_text())]
        print(label, "moved", moved, flush=True)
        summary[label]["moved"] = moved
        (out / "summary.json").write_text(json.dumps(summary, indent=2))


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--bin", type=Path, default=Path("bin/duel_warm"))
    parser.add_argument("--threads", type=int, default=88, choices=range(1, 89))
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    run(args)
    check_moved(args)
