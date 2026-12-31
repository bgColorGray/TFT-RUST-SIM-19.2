import json, sys, time, math, os, random
sys.path.insert(0, '.')
import torch
import torch.nn as nn
import torch.nn.functional as F
from model_clean import load_model, load_features

DEV = torch.device('cuda' if torch.cuda.is_available() else 'cpu')
print("device:", DEV, flush=True)
feats = load_features('all_feats')
labels = json.load(open('all_labels.json'))
ys = torch.tensor([l['y'] for l in labels], dtype=torch.float32)
groups = {}
for i, l in enumerate(labels): groups.setdefault(l['sc_id'], []).append(i)
comp_of = {s: labels[groups[s][0]]['comp'] for s in groups}
comps = sorted(set(comp_of.values()))
print("comps in train labels:", {c: sum(1 for s in groups if comp_of[s]==c) for c in comps}, flush=True)

feats_dev = {k: v.to(DEV) for k, v in feats.items()}
ys_dev = ys.to(DEV)

# 5-fold scenario-level CV: fold k uses 1/5 of scenarios from EACH comp as held-out val (same comp, unseen placements)
# plus also report full leave-one-comp-out for the held-out comp specifically? Simplest robust: 5-fold stratified by comp!
all_sc = sorted(groups)
fold_of = {}
by_comp = {}
for s in all_sc: by_comp.setdefault(comp_of[s], []).append(s)
for c, sl in by_comp.items():
    random.Random(42).shuffle(sl)
    for idx, s in enumerate(sl): fold_of[s] = idx % 5

def score_all(m):
    m.eval()
    out = torch.zeros(len(ys), device=DEV)
    with torch.no_grad():
        for st in range(0, len(ys), 512):
            en = min(st+512, len(ys))
            b = {k: v[st:en] for k, v in feats_dev.items()}
            w, _ = m(b)
            out[st:en] = w[:, 0] - w[:, 1]
    return out.detach()

def topk_stats(scores, sc_list, k=10):
    rm=[]; tm=[]; hit=[]
    for sid in sc_list:
        idx = groups[sid]
        yy = ys[idx].tolist()
        ss = scores[idx].tolist()
        order = sorted(range(len(idx)), key=lambda i: -ss[i])
        rm.append(sum(yy)/len(yy))
        tm.append(sum(yy[i] for i in order[:k])/k)
        hit.append(any(yy[i] > 0.25 for i in order[:k]))
    r = sum(rm)/len(rm); t = sum(tm)/len(tm)
    return r, t, t/(r+1e-6), sum(hit)/len(hit)

orig_m = load_model(DEV).eval()
orig_s = score_all(orig_m)
for f in range(5):
    val = [s for s in all_sc if fold_of[s]==f]
    r, t, ratio, hit = topk_stats(orig_s, val, 10)
    print(f"[ORIG] fold {f}: random={r:.3f} top10={t:.3f} ({ratio:.2f}x) hit(>0.25)={hit:.2f}", flush=True)

def lamblist_loss(s, y, sigma=1.0):
    # indices: [i, j] means y_i vs y_j; loss when y_i > y_j and s_i < s_j -> softplus(s_j - s_i) = softplus(-diff)
    # where diff[i,j] = s_j - s_i via s.unsqueeze(0) - s.unsqueeze(1)
    n = s.shape[0]
    order = torch.argsort(s, descending=True)
    ranks = torch.empty_like(order); ranks[order] = torch.arange(n, device=s.device)
    disc = 1.0 / torch.log2(ranks.float() + 2.0)
    gain = y
    Z = torch.sort(gain, descending=True).values[:10].sum().clamp_min(1e-4)
    delta = torch.abs((gain.unsqueeze(0) - gain.unsqueeze(1)) * (disc.unsqueeze(0) - disc.unsqueeze(1))) / Z
    pos = (y.unsqueeze(1) > y.unsqueeze(0)).float()  # y_j > y_i
    diff = s.unsqueeze(0) - s.unsqueeze(1)  # diff[i,j] = s_j - s_i
    l_mat = delta * pos * F.softplus(-sigma * diff)  # minimize when s_j - s_i negative -> since pos only when y_j>y_i we want s_j > s_i -> minimize softplus(-(s_j - s_i)) = softplus(-diff)
    # verify: if s_j > s_i (correct), diff > 0 -> softplus(-diff) small. correct!
    return l_mat.sum() / (delta * pos).sum().clamp_min(1e-6)

configs = [
    ("frozen_head", 0, 3e-4, 0.0, 8),
    ("kl_2blk_3e5", 2, 3e-5, 3.0, 8),
    ("kl_2blk_1e5", 2, 1e-5, 1.0, 8),
]
for name, nblk, lr, anchor_w, epochs in configs:
    print(f"\n==== {name} (nblk={nblk} lr={lr} anchor={anchor_w}) ====", flush=True)
    agg = {10: [], 20: []}
    for fold in range(5):
        tr_sc = [s for s in all_sc if fold_of[s] != fold]
        va_sc = [s for s in all_sc if fold_of[s] == fold]
        m = load_model(DEV)
        for p in m.parameters(): p.requires_grad = False
        if nblk > 0:
            for blk in m.blocks[-nblk:]:
                for p in blk.parameters(): p.requires_grad = True
        for p in m.ln_f.parameters(): p.requires_grad = True
        for p in m.mlp.parameters(): p.requires_grad = True
        for p in m.head_win.parameters(): p.requires_grad = True
        opt = torch.optim.AdamW([p for p in m.parameters() if p.requires_grad], lr=lr, weight_decay=1e-5)
        for ep in range(epochs):
            m.train()
            perm = list(tr_sc); random.shuffle(perm)
            for st in range(0, len(perm), 8):
                sids = perm[st:st+8]
                idxs = [i for sid in sids for i in groups[sid]]
                b = {k: v[idxs] for k, v in feats_dev.items()}
                w, _ = m(b)
                s = w[:, 0] - w[:, 1]
                loss = sum(lamblist_loss(s[j*40:(j+1)*40], ys_dev[idxs[j*40:(j+1)*40]]) for j in range(len(sids))) / len(sids)
                if anchor_w > 0:
                    with torch.no_grad():
                        wo, _ = orig_m(b); po = torch.softmax(wo[:,0]-wo[:,1], -1)
                    loss = loss + anchor_w * F.kl_div(torch.log_softmax(s, -1), po, reduction='batchmean')
                opt.zero_grad(); loss.backward()
                torch.nn.utils.clip_grad_norm_(m.parameters(), 1.0)
                opt.step()
        sc = score_all(m)
        r10, t10, rt10, h10 = topk_stats(sc, va_sc, 10)
        r20, t20, rt20, h20 = topk_stats(sc, va_sc, 20)
        r5, t5, rt5, h5 = topk_stats(sc, va_sc, 5)
        print(f"  fold {fold}: t5={t5:.3f}({rt5:.2f}x) t10={t10:.3f}({rt10:.2f}x, hit10={h10:.2f}) t20={t20:.3f}({rt20:.2f}x)", flush=True)
        agg[10].append((r10, t10, rt10, h10))
        agg[20].append((r20, t20, rt20, h20))
        # also original on this fold
        ro, to, rto, ho = topk_stats(orig_s, va_sc, 10)
        agg.setdefault('orig10', []).append((ro, to, rto, ho))
        del m
        torch.cuda.empty_cache()
    print(f"SUMMARY {name} (5-fold mean):")
    for key in [10, 20, 'orig10']:
        rows = agg[key]
        r=sum(x[0] for x in rows)/5; t=sum(x[1] for x in rows)/5; h=sum(x[3] for x in rows)/5
        print(f"  {str(key):7s}: 随机={r:.3f} 模型={t:.3f} 富集={t/(r+1e-6):.2f}x Top-K含>25%解命中率={h:.3f}")
