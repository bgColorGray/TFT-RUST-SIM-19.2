import json, sys, time, random
sys.path.insert(0, '/work/train')
import torch, torch.nn as nn, torch.nn.functional as F
from model_clean import load_model, load_features

DEV='cuda'
feats = load_features('/work/train/all_feats')
labels = json.load(open('/work/train/all_labels.json'))
ys = torch.tensor([l['y'] for l in labels], dtype=torch.float32).to(DEV)
groups = {}
for i, l in enumerate(labels): groups.setdefault(l['sc_id'], []).append(i)
all_sc = sorted(groups)
by_comp = {}
comp_of = {s: labels[groups[s][0]]['comp'] for s in all_sc}
for s in all_sc: by_comp.setdefault(comp_of[s], []).append(s)
fold_of = {}
for c, sl in by_comp.items():
    random.Random(42).shuffle(sl)
    for idx, s in enumerate(sl): fold_of[s] = idx % 5
feats_dev = {k: v.to(DEV) for k, v in feats.items()}

def score_all(m):
    m.eval(); out = torch.zeros(len(ys), device=DEV)
    with torch.no_grad():
        for st in range(0, len(ys), 512):
            en = min(st+512, len(ys))
            w, _ = m({k: v[st:en] for k, v in feats_dev.items()})
            out[st:en] = w[:, 0] - w[:, 1]
    return out

def topk_stats(sc, val_sc):
    r=[]; t10=[]; h10=[]; h20=[]
    for sid in val_sc:
        idx = groups[sid]; yy = ys[idx].tolist(); ss = sc[idx].tolist()
        order = sorted(range(len(idx)), key=lambda k: -ss[k])
        r.append(sum(yy)/len(yy))
        t10.append(sum(yy[k] for k in order[:10])/10)
        h10.append(any(yy[k] > 0.25 for k in order[:10]))
        h20.append(any(yy[k] > 0.15 for k in order[:10]))
    rm=sum(r)/len(r); tm=sum(t10)/len(t10)
    return rm, tm, tm/(rm+1e-6), sum(h10)/len(h10), sum(h20)/len(h20)

for name, mode_train, lr in [
    ("listnet_fullpos", "listnet", 2e-5),
    ("listnet_onlypos_sc", "listnet_pos", 2e-5),
]:
    print(f"\n===== {name} =====", flush=True)
    agg=[]
    for fold in range(5):
        tr_sc_all = [s for s in all_sc if fold_of[s]!=fold]
        va_sc = [s for s in all_sc if fold_of[s]==fold]
        if mode_train == "listnet_pos":
            tr_sc = [s for s in tr_sc_all if max(float(ys[groups[s]])) >= 0.2]
        else:
            tr_sc = tr_sc_all
        m = load_model(DEV)
        for p in m.parameters(): p.requires_grad = False
        # only last block + head, small lr
        for p in m.blocks[4].parameters(): p.requires_grad = True
        for p in m.head_win.parameters(): p.requires_grad = True
        opt = torch.optim.AdamW([p for p in m.parameters() if p.requires_grad], lr=lr, weight_decay=1e-4)
        for ep in range(10):
            m.train()
            random.shuffle(tr_sc)
            for st in range(0, len(tr_sc), 6):
                sids = tr_sc[st:st+6]
                idxs = [i for s in sids for i in groups[s]]
                w, _ = m({k: v[idxs] for k, v in feats_dev.items()})
                s = w[:, 0] - w[:, 1]
                loss = 0.0
                for j in range(len(sids)):
                    sl = slice(j*40, (j+1)*40)
                    yj = ys[idxs[j*40:(j+1)*40]]
                    sj = s[sl]
                    # temperature on target to focus on best solutions: softmax(yj / 0.15)
                    q = torch.softmax(yj / 0.15, -1)
                    loss = loss + (-(q * torch.log_softmax(sj / 1.5, -1)).sum())
                loss = loss / len(sids)
                opt.zero_grad(); loss.backward()
                torch.nn.utils.clip_grad_norm_(m.parameters(), 1.0)
                opt.step()
        sc = score_all(m)
        rm, tm, ratio, h10, h20 = topk_stats(sc, va_sc)
        agg.append((rm, tm, ratio, h10, h20))
        print(f"  fold {fold} ({len(tr_sc)} sc): rand={rm:.3f} t10={tm:.3f}({ratio:.2f}x) hit25={h10:.2f} hit15={h20:.2f}", flush=True)
        del m; torch.cuda.empty_cache()
    print(f"SUMMARY {name}: mean rand={sum(a[0] for a in agg)/5:.3f} t10={sum(a[1] for a in agg)/5:.3f} ratio={sum(a[1] for a in agg)/5/(sum(a[0] for a in agg)/5):.2f}x hit25={sum(a[3] for a in agg)/5:.3f} hit15={sum(a[4] for a in agg)/5:.3f}")
