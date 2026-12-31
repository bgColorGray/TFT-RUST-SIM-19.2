import json, sys, time, math
sys.path.insert(0, '/Volumes/Code/jcc-ai/scripts/distill')
import torch
import torch.nn as nn
import torch.nn.functional as F
from model_clean import load_model, load_features

torch.set_num_threads(8)
DEV = torch.device('cpu')
labels = json.load(open('/Volumes/Code/jcc-ai/scripts/distill/rank_labels.json'))
samples = [json.loads(l) for l in open('/Volumes/Code/jcc-ai/scripts/distill/rank_samples.jsonl')]
feats = load_features('/Volumes/Code/jcc-ai/scripts/distill/rank_samples')

N = len(labels)
sc_ids = [l['sc_id'] for l in labels]
splits = [l['split'] for l in labels]
ys = torch.tensor([l['y'] for l in labels], dtype=torch.float32)

groups = {}
for i, sid in enumerate(sc_ids): groups.setdefault(sid, []).append(i)
train_sc = sorted(s for s in groups if splits[groups[s][0]] == 'train')
val_sc = sorted(s for s in groups if splits[groups[s][0]] == 'val')

orig_model = load_model(DEV)
orig_model.eval()
def predict_scores(model):
    out = torch.zeros(N)
    with torch.no_grad():
        for st in range(0, N, 64):
            b = {k: v[st:st+64] for k, v in feats.items()}
            w, _ = model(b)
            if torch.isnan(w).any():
                return torch.full((N,), float('nan'))
            wn = torch.softmax(w.float(), -1)
            wp = wn[:, 0] / (wn[:, 0] + wn[:, 1]).clamp_min(1e-9)
            out[st:st+len(wp)] = wp
    return out

orig_scores = predict_scores(orig_model)

# pairwise training pairs: sample non-zero vs non-positive per scenario
pair_data = []
for sid in train_sc:
    idxs = groups[sid]
    nz = [i for i in idxs if labels[i]['y'] > 0.05]
    for i in nz:
        neg = [j for j in idxs if labels[j]['y'] <= labels[i]['y'] - 0.1]
        for j in neg:
            pair_data.append((i, j, labels[i]['y'] - labels[j]['y']))
print(f"train pairs: {len(pair_data)}", flush=True)

m = load_model(DEV)
for p in m.parameters(): p.requires_grad = False
for blk in m.blocks[3:]:
    for p in blk.parameters(): p.requires_grad = True
for p in m.ln_f.parameters(): p.requires_grad = True
for p in m.mlp.parameters(): p.requires_grad = True
for p in m.head_win.parameters(): p.requires_grad = True
opt = torch.optim.AdamW([p for p in m.parameters() if p.requires_grad], lr=1e-4, weight_decay=1e-5)

def eval_on_val(scores):
    if torch.isnan(scores).any():
        return {"nan": True, "mean_top1_label_wd": float('nan'), "pair_concordance": 0.0, "mean_spearman": float('nan'), "val_top": []}
    sp_all = []; top1_true = []; orig_top1_true = []; random_mean = []; val_top = []
    for sid in val_sc:
        idxs = groups[sid]
        ys_g = [labels[i]['y'] for i in idxs]
        sc_g = [float(scores[i]) for i in idxs]
        os_g = [float(orig_scores[i]) for i in idxs]
        order_s = sorted(range(len(idxs)), key=lambda k: sc_g[k])
        order_y = sorted(range(len(idxs)), key=lambda k: ys_g[k])
        rk_s = [0]*len(idxs); rk_y = [0]*len(idxs)
        for r, k in enumerate(order_s): rk_s[k] = r
        for r, k in enumerate(order_y): rk_y[k] = r
        n = len(idxs)
        d2 = sum((a-b)**2 for a,b in zip(rk_s, rk_y))
        sp_all.append(1 - 6*d2/(n*(n*n-1)))
        order_ft = [idxs[k] for k in sorted(range(len(idxs)), key=lambda k: -sc_g[k])]
        order_or = [idxs[k] for k in sorted(range(len(idxs)), key=lambda k: -os_g[k])]
        val_top.append((sid, order_ft[:3], order_or[:3]))
        bi = max(range(len(idxs)), key=lambda k: sc_g[k])
        oi = max(range(len(idxs)), key=lambda k: os_g[k])
        top1_true.append(ys_g[bi]); orig_top1_true.append(ys_g[oi])
        random_mean.append(sum(ys_g)/len(ys_g))
    agree = 0; tot = 0
    for sid in val_sc:
        idxs = groups[sid]
        for ii, i in enumerate(idxs):
            for j in idxs[ii+1:]:
                if abs(labels[i]['y'] - labels[j]['y']) >= 0.2:
                    tot += 1
                    if (scores[i] > scores[j]) == (labels[i]['y'] > labels[j]['y']): agree += 1
    return {
        "mean_spearman": sum(sp_all)/len(sp_all), "pair_concordance": agree/max(1, tot),
        "mean_top1_label_wd": sum(top1_true)/len(top1_true), "orig_mean_top1_label_wd": sum(orig_top1_true)/len(orig_top1_true),
        "random_mean_label_wd": sum(random_mean)/len(random_mean), "val_top": val_top,
    }

m.eval()
r0 = eval_on_val(predict_scores(m))
print("BASELINE orig:", {k:v for k,v in r0.items() if k!='val_top'}, flush=True)

pa = torch.tensor([p[0] for p in pair_data], dtype=torch.long)
pb = torch.tensor([p[1] for p in pair_data], dtype=torch.long)
pw = torch.tensor([p[2] for p in pair_data], dtype=torch.float32)

best_state = None; best_score = -1e9; t0 = time.time()
# iterate pair batches without merging duplicates (compute s for a and b separately on small batches, efficient enough)
for epoch in range(30):
    m.train()
    perm = torch.randperm(len(pa))
    losses = []
    # 12 batches per epoch of size 96 pairs -> 12 forwards of <=192, ~2s/epoch
    nb = 0
    for st in range(0, len(pa), 96):
        if nb >= 15: break
        nb += 1
        sl = perm[st:st+96]
        ia = pa[sl]; ib = pb[sl]
        uniq = torch.unique(torch.cat([ia, ib])).tolist()
        pos_map = {u: k for k, u in enumerate(uniq)}
        bb = {k: v[uniq] for k, v in feats.items()}
        w, _ = m(bb)
        s = w[:, 0] - w[:, 1]
        ia_pos = torch.tensor([pos_map[i] for i in ia.tolist()], dtype=torch.long)
        ib_pos = torch.tensor([pos_map[i] for i in ib.tolist()], dtype=torch.long)
        diff = s[ia_pos] - s[ib_pos]
        if torch.isnan(diff).any():
            print("NaN detected!", flush=True); break
        loss = (F.softplus(-diff) * pw[sl]).mean()
        opt.zero_grad(); loss.backward()
        torch.nn.utils.clip_grad_norm_(m.parameters(), 1.0)
        opt.step()
        losses.append(float(loss.item()))
    m.eval()
    r = eval_on_val(predict_scores(m))
    sc_key = r['pair_concordance'] + r['mean_top1_label_wd']
    if sc_key > best_score:
        best_score = sc_key; best_state = {k: v.detach().clone() for k, v in m.state_dict().items()}
    print(f"ep {epoch+1:2d} ({time.time()-t0:.0f}s) loss={sum(losses)/max(1,len(losses)):.3f} sp={r['mean_spearman']:.3f} conc={r['pair_concordance']:.3f} top1_lbl={r['mean_top1_label_wd']:.3f}", flush=True)

m.load_state_dict(best_state)
m.eval()
rf = predict_scores(m)
rfin = eval_on_val(rf)
print("BEST eval on val:", {k:v for k,v in rfin.items() if k!='val_top'}, flush=True)
torch.save(m.state_dict(), '/Volumes/Code/jcc-ai/scripts/distill/finetuned_rank_model.pt')

# Build independent verification jobs: for each val scenario, test FT top1/top2/top3, Orig top1/top2/top3, and 3 random candidates at 200 fresh seeds
jobs = []
for sid in val_sc:
    idxs = groups[sid]
    ft_order = sorted(idxs, key=lambda i: -float(rf[i]))
    or_order = sorted(idxs, key=lambda i: -float(orig_scores[i]))
    # random 5 from mid-ranked archive candidates (not in ft top10/or top10)
    exclude = set(ft_order[:10] + or_order[:10])
    rnd_pick = [i for i in idxs if i not in exclude][::7][:5]
    picks = [(f"{sid}_FT{k}", idxs_i) for k, idxs_i in enumerate(ft_order[:3])] + [(f"{sid}_OR{k}", idxs_i) for k, idxs_i in enumerate(or_order[:3])] + [(f"{sid}_RD{k}", idxs_i) for k, idxs_i in enumerate(rnd_pick)]
    for name, idx in picks:
        b = dict(samples[idx]); b['id'] = name; b['seeds'] = 200; b['seed_base'] = 77777777
        jobs.append(json.dumps(b))
open('/Volumes/Code/jcc-ai/scripts/distill/verify_ft_jobs.jsonl', 'w').write("\n".join(jobs) + "\n")
print("wrote verification jobs:", len(jobs), flush=True)
