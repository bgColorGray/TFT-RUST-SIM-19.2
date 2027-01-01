"""Local continuous search client. Accepts an atomic JSON snapshot or existing battle specs."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parent
BIN = ROOT / "target" / "release" / ("duel.exe" if os.name == "nt" else "duel")


def from_specs(files):
    """Combine existing single-opponent specs, rejecting different home contexts."""
    result = {"op": "update", "opponents": []}
    for path in files:
        data = json.loads(Path(path).read_text(encoding="utf-8"))
        away = {k: v for k, v in data.items() if k == "away" or k.startswith("away_")}
        home = {k: v for k, v in data.items() if k not in away and k != "name"}
        if result.setdefault("spec", home) != home:
            raise ValueError("双方场景必须共用同一份我方棋盘和回合")
        result["opponents"].append(dict(away, id=Path(path).stem, weight=1))
    return result


def demo():
    return from_specs(
        ROOT / "specs" / f"yasuo_vs_{name}.json" for name in ("jhin", "jinx", "vayne")
    )


class Solver:
    def __init__(self, cache, threads=8):
        self.proc = subprocess.Popen(
            [BIN, "continuous", str(threads), cache],
            text=True,
            encoding="utf-8",
            stdin=-1,
            stdout=-1,
            start_new_session=(os.name == "posix"),
        )
        self.ready = self.read()
        if not self.ready.get("ready"):
            raise RuntimeError(self.ready)

    def read(self):
        line = self.proc.stdout.readline()
        if not line:
            raise RuntimeError(f"搜索进程已退出 {self.proc.poll()}")
        return json.loads(line)

    def call(self, request):
        print(json.dumps(request, ensure_ascii=False), file=self.proc.stdin, flush=True)
        response = self.read()
        if "error" in response:
            raise ValueError(response["error"])
        return response

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.proc.stdin.close()
        self.proc.wait()
        self.proc.stdout.close()
        if self.proc.returncode:
            raise RuntimeError(f"搜索异常退出 {self.proc.returncode}")


def main():
    parser = argparse.ArgumentParser(description="持续搜索我方综合站位和各对手专用站位")
    src = parser.add_mutually_exclusive_group(required=True)
    src.add_argument("--demo", action="store_true", help="亚索对烬、金克丝和薇恩")
    src.add_argument("--watch", type=Path, help="监听完整 JSON 输入，更新时自动切换")
    src.add_argument("--specs", nargs="+", type=Path, help="同一我方的多份单对手场景")
    src.add_argument("--example", action="store_true", help="输出可编辑的多对手示例")
    parser.add_argument("--threads", type=int, choices=range(1, 9), default=8)
    parser.add_argument(
        "--seconds", type=float, default=0, help="预热后运行秒数，默认持续至 Ctrl+C"
    )
    parser.add_argument("--cache", default=str(ROOT / "duel-cache.sqlite"))
    parser.add_argument("--output", type=Path, help="原子更新最新 JSON 快照")
    args = parser.parse_args()
    if args.example:
        print(json.dumps(demo(), ensure_ascii=False, indent=2))
        return
    sources = [p.resolve() for p in (args.specs or [args.watch]) if p]
    if args.output and args.output.resolve() in sources + [
        Path(args.cache).resolve(),
        BIN.resolve(),
    ]:
        parser.error("输出文件不能覆盖输入")
    request = None if args.watch else demo() if args.demo else from_specs(args.specs)
    if not BIN.exists():
        parser.error("请先在 server_hillclimb 下执行 cargo build --release --locked")
    with Solver(args.cache, args.threads) as solver:
        start = time.monotonic()
        previous = None
        while True:
            try:
                if args.watch:
                    raw = args.watch.read_bytes()
                    if raw != previous:
                        request = json.loads(raw)
                        if not isinstance(request, dict):
                            raise ValueError("输入应为 JSON 对象")
                        request["op"] = "update"
                snapshot = solver.call(
                    request if request is not None else {"op": "snapshot"}
                )
                if args.watch:
                    previous = raw
                    snapshot["input_sha256"] = hashlib.sha256(raw).hexdigest()
                request = None
            except (OSError, ValueError) as exc:
                if not args.watch:
                    raise
                solver.call({"op": "reset"})
                previous = request = None
                snapshot = {"verified": False, "error": str(exc)}
            snapshot["timestamp_ms"] = time.time_ns() // 1000000
            line = json.dumps(snapshot, ensure_ascii=False)
            if args.output:
                tmp = args.output.with_name(f".{args.output.name}.{os.getpid()}.tmp")
                tmp.write_text(line + "\n", encoding="utf-8")
                os.replace(tmp, args.output)
            print(line, flush=True)
            elapsed = time.monotonic() - start
            if args.seconds > 0 and elapsed >= args.seconds:
                break
            time.sleep(min(0.25, args.seconds - elapsed) if args.seconds > 0 else 0.25)


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        sys.exit(130)
