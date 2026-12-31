"""Train listwise judge for Top-K enrichment on GPU (CUDA or MPS).
Designed to run on L1148 (dual-4080) via env vars:
  TFT_MODEL_DIR or TFT_WEIGHTS / TFT_MODEL_CFG for weights/config
  FILES in current dir: all_feats.i64/.f32/.meta.json, all_labels.json
"""
import json, sys, time, math, os, random
sys.path.insert(0, '.')
import torch
import torch.nn as nn
import torch.nn.functional as F
from model_clean import load_model, load_features

DEV = torch.device('cuda' if torch.cuda.is_available() else ('mps' if torch.backends.mps.is_available() else 'cpu'))
print("device:", DEV, torch.cuda.get_device_name(0) if DEV.type=='cuda' else '', flush=True)

feats = load_features('all_feats')
labels = json.load(open('all_labels.json'))
ys = torch.tensor([l['y'] for l in labels], dtype=torch.float32)
groups = {}
for i, l in enumerate(labels): groups.setdefault(l['sc_id'], []).append(i)
sc_split = {s: labels[groups[s][0]]['split'] for s in groups}
train_sc = sorted(s for s in groups if sc_split[s] == 'train')
val_pos_sc = sorted(s for s in groups if sc_split[s] == 'val_pos')
val_comp_sc = sorted(s for s in groups if sc_split[s] == 'val_comp')
print(f"scenarios: train={len(train_sc)}, val_pos={len(val_pos_sc)}, val_comp={len(val_comp_sc)}, total={len(ys)}", flush=True)

# Move all features to GPU once (total < 60MB!) -> lightning fast training!
feats_dev = {k: v.to(DEV) for k, v in feats.items()}
ys_dev = ys.to(DEV)

def model_scores(m, need_w=False):
    m.eval()
    out = torch.zeros(len(ys), device=DEV)
    out_w = torch.zeros(len(ys), device=DEV)
    with torch.no_grad():
        # score all in one batch? 5680 items x 20 tokens -> memory too big for one batch on 16GB? 5680*140*512*2B = 800MB, OK on 4080, but use 512 chunks
        for st in range(0, len(ys), 512):
            en = min(st+512, len(ys))
            b = {k: v[st:en] for k, v in feats_dev.items()}
            w, _ = m(b)
            s = w[:, 0] - w[:, 1]
            out[st:en] = s
            out_w[st:en] = torch.softmax(w.float(), -1)[:, 0]
    return out, out_w

orig_m = load_model(DEV).eval()
orig_s, orig_wp = model_scores(orig_m)

def metrics(scores, sc_list):
    random_m = []; top5 = []; top10 = []; top20 = []; h5 = 0; h10 = 0
    for sid in sc_list:
        idx = groups[sid]
        yy = ys[idx].tolist()
        ss = scores[idx].tolist()
        order = sorted(range(len(idx)), key=lambda k: -ss[k])
        ra = sum(yy)/len(yy)
        t5 = sum(yy[k] for k in order[:5])/5
        t10 = sum(yy[k] for k in order[:10])/10
        t20 = sum(yy[k] for k in order[:20])/20
        random_m.append(ra); top5.append(t5); top10.append(t10); top20.append(t20)
        if any(yy[k] > 0.15 for k in order[:5]): h5 += 1
        if any(yy[k] > 0.15 for k in order[:10]): h10 += 1
    n = len(sc_list)
    return {
        "rand": sum(random_m)/n, "t5": sum(top5)/n, "t10": sum(top10)/n, "t20": sum(top20)/n,
        "hit5": h5/n, "hit10": h10/n,
    }

def fmt(tag, r):
    return f"{tag}: 随机={r['rand']:.3f} | Top-5={r['t5']:.3f}({r['t5']/(r['rand']+1e-6):.2f}x, 命中率{r['hit5']:.2f}) | Top-10={r['t10']:.3f}({r['t10']/(r['rand']+1e-6):.2f}x, 命中率{r['hit10']:.2f})"

print("=== ORIG UNTRAINED ===", flush=True)
print(fmt("val_pos(unseen placements)", metrics(orig_s, val_pos_sc)), flush=True)
print(fmt("val_comp(unseen comps)", metrics(orig_s, val_comp_sc)), flush=True)

def lamblist_loss(s, y, K=10, sigma=1.0):
    # diff[i,j] = s_j - s_i; pos when y_j > y_i -> minimize softplus(-(s_j - s_i)) = softplus(-diff)
    n = s.shape[0]
    order = torch.argsort(s, descending=True)
    ranks = torch.empty_like(order); ranks[order] = torch.arange(n, device=s.device)
    disc = 1.0 / torch.log2(ranks.float() + 2.0)
    gain = y
    Z = torch.sort(gain, descending=True).values[:K].sum().clamp_min(1e-4)
    delta_ndcg = torch.abs((gain.unsqueeze(1) - gain.unsqueeze(0)) * (disc.unsqueeze(1) - disc.unsqueeze(0))) / Z
    pos = (y.unsqueeze(1) > y.unsqueeze(0)).float()  # y_j > y_i
    diff = s.unsqueeze(0) - s.unsqueeze(1)  # s_j - s_i
    l_mat = delta_ndcg * pos * F.softplus(-sigma * diff)
    return l_mat.sum() / (delta_ndcg * pos).sum().clamp_min(1e-6)

results_summary = {}
for run_name, lr, anchor_w, unfreeze_blocks, epochs in [
    ("kl_lowlr", 3e-5, 5.0, 2, 12),
    ("kl_tiny", 1e-5, 2.0, 1, 10),
    ("head_only", 3e-4, 0.5, 0, 15),
]:
    print(f"\n==== {run_name}: lr={lr} anchor={anchor_w} unfreeze={unfreeze_blocks} ep={epochs} ====", flush=True)
    m = load_model(DEV)
    for p in m.parameters(): p.requires_grad = False
    if unfreeze_blocks > 0:
        for blk in m.blocks[-unfreeze_blocks:]:
            for p in blk.parameters(): p.requires_grad = True
    for p in m.ln_f.parameters(): p.requires_grad = True
    for p in m.mlp.parameters(): p.requires_grad = True
    for p in m.head_win.parameters(): p.requires_grad = True
    opt = torch.optim.AdamW([p for p in m.parameters() if p.requires_grad], lr=lr, weight_decay=1e-5)
    best_key = -1e9
    for ep in range(epochs):
        m.train()
        perm = list(train_sc)
        random.shuffle(perm)
        t0 = time.time(); tot_l = 0.0; nb = 0
        for st in range(0, len(perm), 8):
            sids = perm[st:st+8]
            idxs = [i for sid in sids for i in groups[sid]]
            b = {k: v[idxs] for k, v in feats_dev.items()}
            w, _ = m(b)
            s = w[:, 0] - w[:, 1]
            loss = 0.0
            for j, sid in enumerate(sids):
                sl = slice(j*40, (j+1)*40)
                loss = loss + lamblist_loss(s[sl], ys_dev[idxs[j*40:(j+1)*40]], K=10, sigma=1.0)
            loss = loss / len(sids)
            if anchor_w > 0:
                with torch.no_grad():
                    wo, _ = orig_m(b)
                    po = torch.softmax((wo[:,0]-wo[:,1]) / 1.0, -1)
                kl = F.kl_div(torch.log_softmax(s, -1), po, reduction='batchmean')
                loss = loss + anchor_w * kl
            opt.zero_grad(); loss.backward()
            torch.nn.utils.clip_grad_norm_(m.parameters(), 1.0)
            opt.step()
            tot_l += float(loss.item()); nb += 1
        m.eval()
        sc, _ = model_scores(m)
        r_vp = metrics(sc, val_pos_sc)
        r_vc = metrics(sc, val_comp_sc)
        # selection key focuses on Top-10 hit rate & enrichment on BOTH held-out sets
        key = (r_vp['t10']/(r_vp['rand']+1e-6) + r_vc['t10']/(r_vc['rand']+1e-6)) + 2*(r_vp['hit10'] + r_vc['hit10'])
        print(f"ep{ep+1:2d} ({time.time()-t0:.1f}s) loss={tot_l/nb:.3f} | VP t10={r_vp['t10']:.3f}({r_vp['t10']/(r_vp['rand']+1e-6):.2f}x) hit10={r_vp['hit10']:.2f} | VC t10={r_vc['t10']:.3f}({r_vc['t10']/(r_vc['rand']+1e-6):.2f}x) hit10={r_vc['hit10']:.2f} | key={key:.2f}", flush=True)
        if key > best_key:
            best_key = key
            torch.save({k: v.detach().cpu() for k,v in m.state_dict().items()}, f'best_{run_name}.pt')
            best_vp = r_vp; best_vc = r_vc; best_sc = sc.detach().cpu().clone()
    results_summary[run_name] = {'val_pos': best_vp, 'val_comp': best_vc}
    torch.save(best_sc, f'scores_{run_name}.pt')
    print(f"BEST {run_name}:\n  {fmt('val_pos', best_vp)}\n  {fmt('val_comp', best_vc)}", flush=True)

json.dump(results_summary, open('train_summary.json', 'w'), indent=2)
print("ALL TRAINING RUNS DONE", flush=True)
