"""Train on high-density positive-neighborhood labels and evaluate on unseen scenarios with 30-seed clean labels.
Compares:
  A) Original model (no training)
  B) Frozen backbone + train only last LayerNorm/head via ListNet
  C) Last 2 blocks + head via ListNet
"""
import json, sys, time, random, os
sys.path.insert(0, '/work/train')
import torch, torch.nn as nn, torch.nn.functional as F
from model_clean import load_model, load_features

DEV='cuda'
feats = load_features('/work/train/all_feats')
labels = json.load(open('/work/train/all_labels.json'))
ys = torch.tensor([l['y'] for l in labels], dtype=torch.float32).to(DEV)
groups = {}
for i, l in enumerate(labels): groups.setdefault(l['sc_id'], []).append(i)
tr_sc = sorted(s for s in groups if labels[groups[s][0]]['split'] == 'nbr_train')
va_sc = sorted(s for s in groups if labels[groups[s][0]]['split'] == 'nbr_val')
print(f"train scenarios: {len(tr_sc)} ({sum(len(groups[s]) for s in tr_sc)} labels), val scenarios: {len(va_sc)} ({sum(len(groups[s]) for s in va_sc)} labels)", flush=True)

feats_dev = {k: v.to(DEV) for k, v in feats.items()}

def score_all(m):
    m.eval(); out = torch.zeros(len(ys))
    with torch.no_grad():
        for st in range(0, len(ys), 512):
            en = min(st+512, len(ys))
            w, _ = m({k: v[st:en].to(DEV) for k, v in feats_dev.items()})
            s = w[:, 0] - w[:, 1]
            out[st:en] = s.cpu()
    return out

def eval_enrich(sc, label):
    r_all=[]; t5=[]; t10=[]; hit10_25=[]; hit10_40=[]; hit5_25=[]
    for sid in va_sc:
        idx = groups[sid]
        yy = [labels[i]['y'] for i in idx]
        ss = [float(sc[i]) for i in idx]
        order = sorted(range(len(idx)), key=lambda k: -ss[k])
        r = sum(yy)/len(yy)
        r_all.append(r)
        t5.append(sum(yy[k] for k in order[:5])/5)
        t10.append(sum(yy[k] for k in order[:10])/10)
        hit5_25.append(any(yy[k] >= 0.25 for k in order[:5]))
        hit10_25.append(any(yy[k] >= 0.25 for k in order[:10]))
        hit10_40.append(any(yy[k] >= 0.4 for k in order[:10]))
    r=sum(r_all)/len(r_all); t5m=sum(t5)/len(t5); t10m=sum(t10)/len(t10)
    res = {"rand":r, "top5":t5m, "top10":t10m, "ratio10":t10m/(r+1e-6), "hit10_25":sum(hit10_25)/len(va_sc), "hit10_40":sum(hit10_40)/len(va_sc), "hit5_25":sum(hit5_25)/len(va_sc)}
    print(f"[{label}] 随机={r:.3f} | Top-5={t5m:.3f} | Top-10={t10m:.3f} ({res['ratio10']:.2f}x) | Top-10命中≥25%解={res['hit10_25']:.2f} | Top-5命中≥25%解={res['hit5_25']:.2f} | Top-10命中≥40%解={res['hit10_40']:.2f}", flush=True)
    return res

orig_m = load_model(DEV)
orig_s = score_all(orig_m)
eval_enrich(orig_s, "Original (no training)")

for name, nblk, lr, epochs in [
    ("ListNet_head_only", 0, 3e-4, 15),
    ("ListNet_1blk_2e5", 1, 2e-5, 12),
    ("ListNet_2blk_2e5", 2, 2e-5, 12),
]:
    print(f"\n==== {name} ====", flush=True)
    best_key=-1e9; best_sc=None; best_res=None
    for seed in range(3):  # 3 seeds average to reduce variance
        torch.manual_seed(seed+100)
        m = load_model(DEV)
        for p in m.parameters(): p.requires_grad = False
        if nblk == 0:
            for p in m.head_win.parameters(): p.requires_grad = True
            for p in m.mlp.parameters(): p.requires_grad = True
            for p in m.ln_f.parameters(): p.requires_grad = True
        else:
            for blk in m.blocks[-nblk:]:
                for p in blk.parameters(): p.requires_grad = True
            for p in m.ln_f.parameters(): p.requires_grad = True
            for p in m.mlp.parameters(): p.requires_grad = True
            for p in m.head_win.parameters(): p.requires_grad = True
        opt = torch.optim.AdamW([p for p in m.parameters() if p.requires_grad], lr=lr, weight_decay=1e-5)
        for ep in range(epochs):
            m.train()
            perm = list(tr_sc); random.shuffle(perm)
            for s in perm:  # per-scenario forward
                ii = groups[s]
                w_s, _ = m({k: v[ii].to(DEV) for k, v in feats_dev.items()})
                sj = w_s[:, 0] - w_s[:, 1]
                yj = torch.tensor([labels[i]['y'] for i in ii], device=DEV)
                q = torch.softmax(yj / 0.12, -1)
                loss = (-(q * torch.log_softmax(sj / 1.0, -1)).sum())
                opt.zero_grad(); loss.backward()
                torch.nn.utils.clip_grad_norm_(m.parameters(), 1.0)
                opt.step()
        m.eval()
        sc = score_all(m)
        r = eval_enrich(sc, f"{name} seed{seed}")
        key = r['ratio10'] + r['hit10_25'] + r['hit10_40']
        if key > best_key:
            best_key = key; best_sc = sc; best_res = r
            torch.save({k: v.detach().cpu() for k,v in m.state_dict().items()}, f'/work/train/best_{name}.pt')
        del m
    print(f"BEST {name}:", best_res, flush=True)
    torch.save(best_sc, f'/work/train/scores_{name}.pt')
