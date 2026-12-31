"""Pairwise ranking fine-tune of original FightModel on simulator-labeled placements.
Evaluates on unseen opponent placements (val split), then selects Top-1 per scenario for simulator verification.
"""
import json, sys, time, math
sys.path.insert(0, '/Volumes/Code/jcc-ai/scripts/distill')
import torch
import torch.nn as nn
import torch.nn.functional as F
from model_clean import load_model, load_features

DEV = torch.device('mps')
labels = json.load(open('/Volumes/Code/jcc-ai/scripts/distill/rank_labels.json'))
samples = [json.loads(l) for l in open('/Volumes/Code/jcc-ai/scripts/distill/rank_samples.jsonl')]
feats = load_features('/Volumes/Code/jcc-ai/scripts/distill/rank_samples')

N = len(labels)
sc_ids = [l['sc_id'] for l in labels]
splits = [l['split'] for l in labels]
ys = torch.tensor([l['y'] for l in labels], dtype=torch.float32)

# group indices by sc_id
groups = {}
for i, sid in enumerate(sc_ids): groups.setdefault(sid, []).append(i)
train_sc = [s for s in sorted(groups) if groups[s] and splits[groups[s][0]] == 'train']
val_sc = [s for s in sorted(groups) if groups[s] and splits[groups[s][0]] == 'val']

# pre-load original (frozen) predictions for baseline scoring
orig_model = load_model('mps')
orig_model.eval()
def predict_scores(model):
    out = torch.zeros(N)
    with torch.no_grad():
        for st in range(0, N, 128):
            b = {k: v[st:st+128].to(DEV) for k, v in feats.items()}
            w, _ = model(b)
            wn = torch.softmax(w.float(), -1)
            # prob of winning = P(win) vs P(loss) (classes 0 and 1)
            wp = wn[:, 0] / (wn[:, 0] + wn[:, 1]).clamp_min(1e-9)
            out[st:st+len(wp)] = wp.cpu()
    return out

orig_scores = predict_scores(orig_model)

# build pairwise pairs per training scenario (favor pairs with label gap > 0.1, plus non-zero vs zero)
train_pairs_a = []; train_pairs_b = []; train_w = []
for sid in train_sc:
    idxs = groups[sid]
    y_s = [labels[i]['y'] for i in idxs]
    nz = [i for i in idxs if labels[i]['y'] > 0.05]
    others = idxs
    pairs = []
    for i in nz:
        # pair each positive with 12 random negatives + some zero-index negatives
        for j in others:
            if labels[j]['y'] < labels[i]['y'] - 0.05:
                pairs.append((i, j, labels[i]['y'] - labels[j]['y']))
    # also add negative-negative pairs from margin-like differences? skip (label 0 vs 0 uninformative)
    for (i, j, gap) in pairs:
        train_pairs_a.append(i); train_pairs_b.append(j); train_w.append(min(gap, 0.5))

print(f"train scenarios={len(train_sc)}, pairs={len(train_pairs_a)}; val scenarios={len(val_sc)}")

# Also use BCE regression on all non-zero labels (regression toward empirical win prob) with small weight
pos_idx = [i for i in range(N) if splits[i] == 'train' and labels[i]['y'] > 0.0]

m = load_model('mps')
# unfreeze last 2 blocks + head only (faster convergence, less overfit)
for p in m.parameters(): p.requires_grad = False
for blk in m.blocks[3:]:
    for p in blk.parameters(): p.requires_grad = True
for p in m.ln_f.parameters(): p.requires_grad = True
for p in m.mlp.parameters(): p.requires_grad = True
for p in m.head_win.parameters(): p.requires_grad = True

opt = torch.optim.AdamW([p for p in m.parameters() if p.requires_grad], lr=3e-4, weight_decay=1e-4)
pa = torch.tensor(train_pairs_a); pb = torch.tensor(train_pairs_b); pw = torch.tensor(train_w)

def eval_on_val(model):
    scores = predict_scores(model)
    sp_all = []; top1_true = []; orig_top1_true = []; random_mean = []; overlap_top5 = 0
    for sid in val_sc:
        idxs = groups[sid]
        ys_g = [labels[i]['y'] for i in idxs]
        sc_g = [float(scores[i]) for i in idxs]
        os_g = [float(orig_scores[i]) for i in idxs]
        # rank correlation
        order_s = sorted(range(len(idxs)), key=lambda k: sc_g[k])
        order_y = sorted(range(len(idxs)), key=lambda k: ys_g[k])
        rk_s = [0]*len(idxs)
        rk_y = [0]*len(idxs)
        for r, k in enumerate(order_s): rk_s[k] = r
        for r, k in enumerate(order_y): rk_y[k] = r
        n = len(idxs)
        d2 = sum((a-b)**2 for a,b in zip(rk_s, rk_y))
        rho = 1 - 6*d2/(n*(n*n-1))
        sp_all.append(rho)
        bi = max(range(len(idxs)), key=lambda k: sc_g[k])
        oi = max(range(len(idxs)), key=lambda k: os_g[k])
        top1_true.append(ys_g[bi])
        orig_top1_true.append(ys_g[oi])
        random_mean.append(sum(ys_g)/len(ys_g))
        # overlap of best chosen with best-true scenario? instead check pair concordance on non-tied pairs
    # pairwise concordance on non-zero pairs in val
    agree = 0; tot = 0
    for sid in val_sc:
        idxs = groups[sid]
        for ii, i in enumerate(idxs):
            for j in idxs[ii+1:]:
                if abs(labels[i]['y'] - labels[j]['y']) >= 0.2:
                    tot += 1
                    if (scores[i] > scores[j]) == (labels[i]['y'] > labels[j]['y']): agree += 1
    return {
        "mean_spearman": sum(sp_all)/len(sp_all),
        "pair_concordance": agree/max(1, tot),
        "mean_top1_label_wd": sum(top1_true)/len(top1_true),
        "orig_mean_top1_label_wd": sum(orig_top1_true)/len(orig_top1_true),
        "random_mean_label_wd": sum(random_mean)/len(random_mean),
    }

t0 = time.time()
print("BASELINE (before fine-tune):", eval_on_val(m))
best_state = None
best_key = -1
# mix pairwise training + BCE toward label on nonzero candidates to give calibrated high scores to winners
import os
MAX_EP = int(os.environ.get("MAX_EP", "40"))
for epoch in range(MAX_EP):
    m.train()
    perm = torch.randperm(len(pa))
    epoch_loss = 0.0; n_batches = 0
    for st in range(0, len(pa), 512):
        sl = perm[st:st+512]
        ia = pa[sl]; ib = pb[sl]
        uniq = torch.unique(torch.cat([ia, ib])).tolist()
        bb = {k: v[uniq].to(DEV) for k, v in feats.items()}
        w, _ = m(bb)
        # map original global index to position in uniq
        idx_map = torch.full((N,), -1, dtype=torch.long)
        idx_map[uniq] = torch.arange(len(uniq))
        sa = idx_map[ia]; sb = idx_map[ib]
        s = w[:, 0] - w[:, 1]  # score logit margin (win vs loss)
        sa = s[sa.to(DEV)]
        sb = s[sb.to(DEV)]
        wgt = torch.tensor(train_w, device=DEV)[sl]
        loss = (F.softplus(-(sa - sb)) * wgt).sum() / wgt.sum().clamp_min(1e-6)
        opt.zero_grad(); loss.backward()
        torch.nn.utils.clip_grad_norm_(m.parameters(), 1.0)
        opt.step()
        epoch_loss += float(loss.item()); n_batches += 1
        if epoch == 0 and n_batches == 2: print('first 2 batches took', round(time.time()-t0,1), 's', flush=True)
    if (epoch+1) % max(1, MAX_EP//4) == 0:
        m.eval()
        r = eval_on_val(m)
        key = r['pair_concordance'] + r['mean_top1_label_wd']
        if key > best_key:
            best_key = key
            best_state = {k: v.detach().cpu().clone() for k, v in m.state_dict().items()}
        print(f"epoch {epoch+1:2d} ({time.time()-t0:.0f}s) loss={epoch_loss/max(1,n_batches):.3f} | val spearman={r['mean_spearman']:.3f} concordance={r['pair_concordance']:.3f} top1_label={r['mean_top1_label_wd']:.3f} (orig {r['orig_mean_top1_label_wd']:.3f}, rand {r['random_mean_label_wd']:.4f})")

m.load_state_dict(best_state)
torch.save(m.state_dict(), '/Volumes/Code/jcc-ai/scripts/distill/finetuned_rank_model.pt')
final_scores = predict_scores(m)
# save Top-5 from finetuned, Top-5 from orig, and random 5 per val scenario for independent 200-seed simulator test
top_sel = []
for sid in val_sc:
    idxs = groups[sid]
    ft_order = sorted(idxs, key=lambda i: -float(final_scores[i]))
    or_order = sorted(idxs, key=lambda i: -float(orig_scores[i]))
    top_sel.append({"sc_id": sid, "ft_top": ft_order[:5], "orig_top": or_order[:5], "indices": idxs})
json.dump({"top_sel": top_sel}, open('/Volumes/Code/jcc-ai/scripts/distill/val_selections.json','w'))
# write independent evaluation jobs with fresh seeds 77777777
jobs = []
seen = set()
for item in top_sel:
    idxs = item['indices']
    pick = list(set(item['ft_top'] + item['orig_top']))[:8]
    for k, i in enumerate(pick):
        s = samples[i]
        b = dict(s); b['id'] = f"{item['sc_id']}_p{k}_idx{i}"; b['seeds'] = 200; b['seed_base'] = 77777777
        jobs.append(json.dumps(b))
        seen.add((item['sc_id'], i))
# also baseline
for item in top_sel:
    # find baseline? include first archive item as random candidate
    i = item['indices'][len(item['indices'])//2]
    s = samples[i]; b = dict(s); b['id'] = f"{item['sc_id']}_rand_idx{i}"; b['seeds'] = 200; b['seed_base'] = 77777777
    jobs.append(json.dumps(b))
open('/Volumes/Code/jcc-ai/scripts/distill/verify_finetuned_jobs.jsonl','w').write("\n".join(jobs)+"\n")
json.dump(top_sel, open('/Volumes/Code/jcc-ai/scripts/distill/val_selections.json','w'), indent=2)
print("verification jobs written:", len(jobs))
