"""Project path helpers: resolve third-party binaries and data relative to repo root."""
import os
from pathlib import Path

PROJECT_ROOT = Path(__file__).resolve().parent.parent
SIM_DIR = PROJECT_ROOT / "third_party" / "TFT-RUST-SIM-19.2"
MODEL_DIR = PROJECT_ROOT / "third_party" / "TFT-FIGHT-MODEL-19.2"
META_DATA_DIR = PROJECT_ROOT / "third_party" / "jcc-meta-data"
RESULTS_DIR = PROJECT_ROOT / "results"
TORCH_LIB = PROJECT_ROOT / "envs" / "torch211_env" / "lib" / "python3.12" / "site-packages" / "torch" / "lib"

SIM_BIN = str(SIM_DIR / "target" / "release" / "examples" / "eval_cands")
MODEL_BIN = str(MODEL_DIR / "target" / "release" / "tft-fight-model")


def runtime_env():
    env = dict(os.environ)
    env["TFT_DATA"] = str(SIM_DIR / "data")
    env["TFT_ROOT"] = str(SIM_DIR)
    env["DYLD_LIBRARY_PATH"] = str(TORCH_LIB) + (":" + env["DYLD_LIBRARY_PATH"] if env.get("DYLD_LIBRARY_PATH") else "")
    return env


def run_batch(jobs, n_threads=8):
    """Run eval_cands on a list of job dicts (writing scratch files under results/batches) and return {id: result}."""
    import json, subprocess
    bdir = RESULTS_DIR / "batches"
    bdir.mkdir(parents=True, exist_ok=True)
    in_p = bdir / "in.jsonl"
    out_p = bdir / "out.jsonl"
    in_p.write_text("\n".join(json.dumps(j, ensure_ascii=False) for j in jobs) + "\n")
    subprocess.run([SIM_BIN, str(in_p), str(out_p), str(n_threads)], check=True, env=runtime_env(), stderr=subprocess.DEVNULL)
    out = {}
    for line in out_p.read_text().splitlines():
        if line.strip():
            d = json.loads(line)
            out[d["id"]] = d
    return out
