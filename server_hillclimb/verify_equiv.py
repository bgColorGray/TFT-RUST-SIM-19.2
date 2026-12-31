import json, subprocess, os, sys
sys.path.insert(0, '/root/sim_hc')
env = dict(os.environ, TFT_DATA="/root/sim_hc/src/data")
spec = json.load(open("/root/sim_hc/specs/yasuo_vs_jhin.json"))
hb = spec["home"]
ab = spec["away"]
subprocess.run(["/root/sim_hc/bin/hillclimb_server", "climb", "/root/sim_hc/specs/yasuo_vs_jhin.json", "coord_multi", "3", "16", "0", "none", "0,2,4,6,8,10,12,14,16,18,20,22,24,26,28,30", "100", "/tmp/cl_verify.json"], check=True, env=env)
d = json.load(open("/tmp/cl_verify.json"))
fjobs = []
pos_check = [("baseline_default", d["validation"]["baseline_default"]["pos"]), ("baseline_mirror_x", d["validation"]["baseline_mirror_x"]["pos"])] + [(f"top{i}", d["validation"][f"top{i}"]["pos"]) for i in range(5)]
for idx, (nm, pos) in enumerate(pos_check):
    hh = [list(u) for u in hb]
    for i in range(len(hh)):
        hh[i][2], hh[i][3] = pos[i]
    fjobs.append(json.dumps({"id": f"p{idx}", "stage": 4, "round": 2, "home": hh, "away": ab, "home_level": spec["home_level"], "away_level": spec["away_level"], "seeds": 100, "seed_base": 999999937}))
open("/tmp/vf_in.jsonl", "w").write("\n".join(fjobs) + "\n")
subprocess.run(["/opt/jcc-sim/fast_sim", "serve", "/tmp/vf_in.jsonl", "/tmp/vf_out.jsonl", "6"], env=env, check=True)
fmap = {json.loads(l)["id"]: json.loads(l) for l in open("/tmp/vf_out.jsonl")}
for i, (nm, _) in enumerate(pos_check):
    wr_orig = fmap[f"p{i}"]["win"]
    wr_ours = d["validation"][nm]["win_rate"]
    match = "MATCH" if abs(wr_orig - wr_ours) < 1e-9 else "DIFF"
    print(f"{nm}: original fast_sim={wr_orig:.3f} vs local-Name engine={wr_ours:.3f} -> {match}")
