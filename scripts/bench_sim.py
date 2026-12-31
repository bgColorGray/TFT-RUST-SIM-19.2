import subprocess, time, concurrent.futures
BIN='./repos/TFT-RUST-SIM-19.2/target/release/examples/match_fight_standalone'
def run(n, case):
    t=time.time()
    out=subprocess.run([BIN,case,str(n)],capture_output=True,text=True).stdout.strip()
    return time.time()-t, out
# 1 thread sequential
for label, case, n in [
    ("5v5-ish small board (Alune/Ashe mirror 5 units)", 'sym_ashe_5_side_1.json', 40),
    ("7v7 example comp (example.jsonl)", 'match_path_case.json', 40),
]:
    # warmup once (excludes image load since image is cached in OS page cache, but each process reloads; measure pure loop inside binary too)
    dt, out = run(n, case)
    print(f"[1 thread] {label}: N={n} total wall {dt:.2f}s -> {dt*1000/n:.1f} ms/fight  ({out})")
# 8 threads parallel
for label, case in [("7v7 example comp", 'match_path_case.json')]:
    t=time.time()
    with concurrent.futures.ThreadPoolExecutor(max_workers=8) as ex:
        list(ex.map(lambda _: run(40, case), range(8)))
    dt=time.time()-t
    print(f"[8 processes parallel] {label}: 320 fights in {dt:.2f}s -> effective {dt*1000/320:.2f} ms/fight ({320/dt:.0f} fights/s)")
