"""Train positioning judge with LambdaLoss (NDCG@10 optimization) + KL anchor to pretrained model.
Evaluates Top-K enrichment on TWO held-out sets:
  - val_pos: unseen opponent placements from known comps
  - val_comp: placements from NEVER-SEEN opponent comps (Ziggs, Viego)
"""
import json, sys, time, math, os, random
import numpy as np
import torch
import torch.nn as nn
import torch.nn.functional as F

HERE = '/Volumes/Code/jcc-ai/scripts/distill'
sys.path.insert(0, HERE)
from model_clean import load_model, load_features, cfg, relation

DEV = torch.device('cuda') if torch.cuda.is_available() else (torch.device('mps') if torch.backends.mps.is_available() else torch.device('cpu'))
torch.set_num_threads(8)
print("training device:", DEV, flush=True)

# Run export_tensors
env = dict(os.environ, DYLD_LIBRARY_PATH='/Volumes/Code/jcc-ai/envs/torch211_env/lib/python3.12/site-packages/torch/lib')
subprocess_env = env
import subprocess
subprocess.run(['/Volumes/Code/jcc-ai/third_party/TFT-FIGHT-MODEL-19.2/target/release/export_tensors',
                f'{HERE}/large_data/all_samples.jsonl', f'{HERE}/large_data/all_feats'], check=True, env=subprocess_env)
feats = load_features(f'{HERE}/large_data/all_feats')
labels = json.load(open(f'{HERE}/large_data/all_labels.json'))
ys = torch.tensor([l['y'] for l in labels], dtype=torch.float32)
groups = {}
for i, l in enumerate(labels): groups.setdefault(l['sc_id'], []).append(i)
sc_split = {s: labels[groups[s][0]]['split'] for s in groups}
train_sc = sorted(s for s in groups if sc_split[s] == 'train')
val_pos_sc = sorted(s for s in groups if sc_split[s] == 'val_pos')
val_comp_sc = sorted(s for s in groups if sc_split[s] == 'val_comp')
print(f"scenarios: train={len(train_sc)}, val_pos={len(val_pos_sc)}, val_comp={len(val_comp_sc)}, total labels={len(ys)}", flush=True)

def move_batch(idxs):
    return {k: v[idxs].to(DEV) for k, v in feats.items()}

def score_model(model):
    out = torch.zeros(len(ys))
    model.eval()
    with torch.no_grad():
        for st in range(0, len(ys), 128):
            b = move_batch(list(range(st, min(st+128, len(ys)))))
            w, _ = model(b)
            wn = torch.softmax(w.float(), -1)
            # use win/(win+loss) prob, plus continuous logit for smoother ordering: w[:,0]-w[:,1] is smoother!
            s = w[:, 0] - w[:, 1]
            out[st:st+len(s)] = s.detach().cpu()
    return out

orig_m = load_model(DEV)
orig_s = score_model(orig_m)

def metrics_for(scores, sc_list, label):
    """For each scenario (40 candidates): baseline mean win rate vs model Top-5 / Top-10 mean win rate, good-hit capture."""
    random_m = []; top5_m = []; top10_m = []; hit_good10 = []; hit_good5 = []
    for sid in sc_list:
        idx = groups[sid]
        yy = [float(ys[i]) for i in idx]
        ss = [float(scores[i]) for i in idx]
        order = sorted(range(len(idx)), key=lambda k: -ss[k])
        m_all = sum(yy)/len(yy)
        t5 = sum(yy[k] for k in order[:5])/5
        t10 = sum(yy[k] for k in order[:10])/10
        random_m.append(m_all); top5_m.append(t5); top10_m.append(t10)
        hit_good10.append(any(y > 0.2 for y in [yy[k] for k in order[:10]]))
        hit_good5.append(any(y > 0.2 for y in [yy[k] for k in order[:5]]))
    rm = sum(random_m)/len(random_m); t5m = sum(top5_m)/len(top5_m); t10m = sum(top10_m)/len(top10_m)
    print(f"[{label}] 随机均值={rm:.3f} | Top-5均胜={t5m:.3f} ({t5m/(rm+1e-6):.2f}x) | Top-10均胜={t10m:.3f} ({t10m/(rm+1e-6):.2f}x) | Top-10含>20%胜率解场景={sum(hit_good10)}/{len(sc_list)}", flush=True)
    return {"random": rm, "top5": t5m, "top10": t10m, "top10_hit": sum(hit_good10)/len(sc_list), "top5_hit": sum(hit_good5)/len(sc_list)}

print("=== ORIG UNTRAINED ===", flush=True)
metrics_for(orig_s, val_pos_sc, "orig val_pos")
metrics_for(orig_s, val_comp_sc, "orig val_comp")

# Precompute reference KL distribution (softmax of orig_s / tau) on train set to anchor backbone outputs
orig_train_s = orig_s[[i for s in train_sc for i in groups[s]]].to(DEV)
train_idx_list = [[i for s in train_sc for i in groups[s]][k] for k in range(len(train_sc)*40)]
orig_train_s = orig_s[train_idx_list].to(DEV)

def run_experiment(mode, lr, anchor_w, epochs=12, n_unfreeze_blocks=2):
    print(f"\n================ {mode} lr={lr} anchor_w={anchor_w} blocks={n_unfreeze_blocks} ================", flush=True)
    m = load_model(DEV)
    if n_unfreeze_blocks == 0:
        for p in m.parameters(): p.requires_grad = False
        # train only a small MLP scoring head on frozen logits+features? Instead unfreeze ONLY ln_f + head_win at very low lr
        pass
    for p in m.parameters(): p.requires_grad = False
    for blk in m.blocks[-n_unfreeze_blocks:]:
        for p in blk.parameters(): p.requires_grad = True
    for p in m.ln_f.parameters(): p.requires_grad = True
    for p in m.mlp.parameters(): p.requires_grad = True
    for p in m.head_win.parameters(): p.requires_grad = True
    opt = torch.optim.AdamW([p for p in m.parameters() if p.requires_grad], lr=lr, weight_decay=1e-5)
    tau = 0.5
    best = None; best_key = -1e9
    for ep in range(epochs):
        m.train()
        random.shuffle(train_sc)
        t0 = time.time(); n_step = 0; ls_sum = 0.0
        # one scenario = one list of 40 candidates (listwise!)
        for st in range(0, len(train_sc), 4):  # mini-batch 4 scenarios = 160 items forward
            sids = train_sc[st:st+4]
            batch_idx = []
            for sid in sids: batch_idx.extend(groups[sid])
            b = move_batch(batch_idx)
            w, _ = m(b)
            s = w[:, 0] - w[:, 1]  # [4*40]
            loss = 0.0; cnt = 0
            for j, sid in enumerate(sids):
                sl = slice(j*40, (j+1)*40)
                sj = s[sl]; yj = ys[batch_idx[j*40:(j+1)*40]].to(DEV)
                # LambdaLoss with NDCG@10 gain: rel = y (continuous relevance), top-K importance
                # Precompute pairwise gains of true labels at top positions vs current top ranks
                # Standard empirical LambdaLoss: P_ij = sigmoid(-(s_i - s_j)), weighted by |delta NDCG| and delta rank importance
                # Approximation: pairwise logistic loss weighted by exp(y_i - y_j) difference on top half of labels
                pair_diff = sj.unsqueeze(0) - sj.unsqueeze(1)  # s_j - s_i at [i,j]? unsqueeze(0)=row(s_i across cols) -> [j,i] = s_j - s_i
                # explicitly: S_j - S_i matrix
                diff = sj.unsqueeze(1) - sj.unsqueeze(0)  # [i,j] = s_j - s_i
                rel_diff = yj.unsqueeze(1) - yj.unsqueeze(0)  # [i,j] = y_j - y_i > 0 means j better than i
                # weight = importance of putting better ones in top 10: weight by (exp(y_j) - exp(y_i)) or y diff scaled
                # Better: NDCG gain at rank 0..9: |log(1+r_i) - log(1+r_j)| / log(2 + pos)
                # simple & robust LambdaRank approximation:
                wt = torch.clamp(rel_diff, min=0.0) * torch.exp(torch.clamp(rel_diff, max=2.0))
                mask = rel_diff > 0.15  # only pairs with meaningful gap
                l_lam = (torch.log1p(torch.exp(-diff)) * wt * mask).sum() / (wt * mask).sum().clamp_min(1e-6)
                # also BCE classification on labels (win if y>0.15) with soft target
                l_reg = F.mse_loss(sj / 6.0, yj * 4.0 - 0.5)  # weak calibration anchor
                loss = loss + l_lam + 0.2*l_reg
                cnt += 1
            loss = loss / cnt
            # KL anchor to original model's distribution on this mini-batch
            if anchor_w > 0:
                with torch.no_grad():
                    wo, _ = orig_m(b)
                    po = torch.softmax((wo[:, 0] - wo[:, 1]) / tau, -1)
                p_cur = torch.softmax(s / tau, -1)
                kl = F.kl_div(torch.log(p_cur.clamp_min(1e-9)), po, reduction='batchmean')
                loss = loss + anchor_w * kl
            opt.zero_grad(); loss.backward()
            torch.nn.utils.clip_grad_norm_(m.parameters(), 1.0)
            opt.step()
            n_step += 1; ls_sum += float(loss.item())
        scores = score_model(m)
        r_vp = metrics_for(scores, val_pos_sc, f"{mode} ep{ep+1} val_pos")
        r_vc = metrics_for(scores, val_comp_sc, f"{mode} ep{ep+1} val_comp")
        key = (r_vp['top10'] / (r_vp['random']+1e-6) + r_vc['top10'] / (r_vc['random']+1e-6)) + (r_vp['top10_hit'] + r_vc['top10_hit'])
        print(f"  ep{ep+1} ({time.time()-t0:.0f}s) loss={ls_sum/max(1,n_step):.3f} sel_key={key:.3f}", flush=True)
        if key > best_key:
            best_key = key
            best = {k: v.detach().cpu().clone() for k, v in m.state_dict().items()}
            torch.save(best, f'{HERE}/large_data/best_{mode}.pt')
    # final metrics from best
    m.load_state_dict(best)
    sc = score_model(m)
    print(f"BEST {mode}:", flush=True)
    r1 = metrics_for(sc, val_pos_sc, f"{mode} BEST val_pos")
    r2 = metrics_for(sc, val_comp_sc, f"{mode} BEST val_comp")
    # save selected Top-50 for end-to-end simulator verification on val_pos & val_comp
    json.dump({"sc": sc.tolist()}, open(f'{HERE}/large_data/scores_{mode}.json', 'w'))
    return m

import sys
mode = sys.argv[1] if len(sys.argv)>1 else "anchor"
if mode == "anchor":
    run_experiment("anchor_lr1e5", lr=1e-5, anchor_w=2.0, epochs=10)
elif mode == "lowlr":
    run_experiment("lowlr_lr5e6", lr=5e-6, anchor_w=0.5, epochs=10)
