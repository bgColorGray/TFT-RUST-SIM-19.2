import json, sys, time, math, numpy as np
sys.path.insert(0, '/Volumes/Code/jcc-ai/scripts/distill')
import torch
import torch.nn as nn
import torch.nn.functional as F
from model_clean import load_model, load_features, cfg, D, HEADS, FF, RELATIONS

torch.set_num_threads(8)
DEV = torch.device('mps')

# load features via Rust export
import subprocess, os
env = dict(os.environ, DYLD_LIBRARY_PATH='/Volumes/Code/jcc-ai/envs/torch211_env/lib/python3.12/site-packages/torch/lib')
subprocess.run(['/Volumes/Code/jcc-ai/third_party/TFT-FIGHT-MODEL-19.2/target/release/export_tensors',
                '/Volumes/Code/jcc-ai/scripts/distill/clean_judge_samples.jsonl',
                '/Volumes/Code/jcc-ai/scripts/distill/clean_judge_feats'], check=True, env=env)
feats = load_features('/Volumes/Code/jcc-ai/scripts/distill/clean_judge_feats')
labels = json.load(open('/Volumes/Code/jcc-ai/scripts/distill/clean_judge_labels.json'))
ys = torch.tensor([l['y'] for l in labels], dtype=torch.float32)
groups = {}
for i, l in enumerate(labels): groups.setdefault(l['sc_id'], []).append(i)
train_sc = sorted([s for s in groups if labels[groups[s][0]]['split'] == 'train'])
val_sc = sorted([s for s in groups if labels[groups[s][0]]['split'] == 'val'])

print("train label mean:", float(ys[[i for s in train_sc for i in groups[s]]].mean()),
      "val label mean:", float(ys[[i for s in val_sc for i in groups[s]]].mean()), flush=True)

# Build SpaceModel: same backbone but per-home-unit attention readout (no mean pool!)
class SpaceJudge(nn.Module):
    def __init__(self, init_from=None):
        super().__init__()
        m = load_model('cpu')
        self.backbone = m  # keep full model, we'll override its readout by monkeypatching forward pieces? Simpler: subclass/compose by copying modules
        self.mod = m
        # small attention-pool + bilinear query readout over our 28-unit tokens
        self.query = nn.Parameter(torch.randn(1, 1, D) * 0.02)
        self.score_mlp = nn.Sequential(nn.Linear(D*2, D), nn.GELU(), nn.Linear(D, 1))
    def forward(self, b):
        m = self.mod
        n = b["champ"].shape[0]
        pdt = m.global_lin.weight.dtype
        b = {k: (v.to(pdt) if v.dtype == torch.float32 else v) for k, v in b.items()}
        dev = b["champ"].device
        U, T, A, C = 56, 40, 12, 20
        side_u = torch.tensor([k // (U // 2) for k in range(U)], device=dev)
        side_t = torch.tensor([k // (T // 2) for k in range(T)], device=dev)
        side_a = torch.tensor([k // (A // 2) for k in range(A)], device=dev)
        side_c = torch.tensor([k // (C // 2) for k in range(C)], device=dev)
        def summed(e, ids): return (e(ids) * (ids != 0).float().unsqueeze(-1)).sum(2)
        def there(ids): return (ids != 0).float().unsqueeze(-1)
        from model_clean import relation
        units = (m.champ(b["champ"]) + m.star(b["star"]) + m.cost(b["cost"]) + m.hex(b["hex"])
                 + m.side(side_u) + summed(m.item, b["items"]) + summed(m.unit_trait, b["unit_traits"])
                 + m.unit_num(b["unit_num"]) + m.kind.weight[1])
        traits = m.traits(b["traits"]) + m.side(side_t) + m.trait_num(b["trait_num"]) + m.kind.weight[2]
        enc = b["encounter"].clamp_max(cfg["n_encounters"] - 1)
        fight = m.global_lin(b["fight"]) + m.encounter(enc) * there(b["encounter"]) + m.kind.weight[0]
        h = torch.cat([fight.unsqueeze(1), units, traits,
                       m.augment(b["augments"]) + m.side(side_a) + m.kind.weight[3],
                       m.charm(b["charms"]) + m.side(side_c) + m.kind.weight[4]], 1)
        valid = torch.cat([torch.ones(n, 1, device=dev), b["unit_valid"], b["trait_valid"],
                           (b["augments"] != 0).float(), (b["charms"] != 0).float()], 1)
        empty = (valid == 0).view(n, 1, 1, -1)
        rel = relation(b["hex"], side_u.unsqueeze(0).expand(n, U))
        others = T + A + C
        for blk in m.blocks:
            near = F.pad(blk.near(rel).permute(0, 3, 1, 2), [1, others, 1, others], value=0.0)
            h = blk(h, empty, near)
        h = m.ln_f(h)
        # HOME tokens: indices 1..29 (first 28 of U are side 0). Opponent tokens: 29..57
        home_h = h[:, 1:1+28]     # [B, 28, D]
        opp_mean = h[:, 1+28:1+56].mean(1)  # [B, D]
        # cross-attention: opponent context attends to our home token positions
        q = self.query.expand(n, -1, -1)
        attn = torch.softmax((q @ home_h.transpose(1, 2)).squeeze(1) / math.sqrt(D), -1).unsqueeze(1)  # [B,1,28]
        pooled = (attn @ home_h).squeeze(1)  # [B, D]
        feat = torch.cat([pooled, opp_mean + fight], -1)
        s = self.score_mlp(feat).squeeze(-1)  # raw logit score (higher = better)
        return s

def evaluate(scores, name):
    # scores: [N] higher better. Metrics on val (5 unseen scenarios, 30-seed clean labels):
    # 1) Spearman per scenario, 2) Pairwise concordance on |diff|>0.2, 3) Top-1 label win of each scenario
    top1 = []; rand = []; sp_list = []; conc_a = 0; conc_t = 0
    for sid in val_sc:
        idx = groups[sid]
        yy = [float(ys[i]) for i in idx]
        ss = [float(scores[i]) for i in idx]
        bi = max(range(len(idx)), key=lambda k: ss[k])
        top1.append(yy[bi]); rand.append(sum(yy)/len(yy))
        # spearman
        def rk(xs):
            order=sorted(range(len(xs)), key=lambda k: xs[k]); r=[0]*len(xs)
            for p,k in enumerate(order): r[k]=p
            return r
        ra, rb = rk(ss), rk(yy); n=len(idx)
        sp_list.append(1 - 6*sum((a-b)**2 for a,b in zip(ra,rb))/(n*(n*n-1)))
        for ii,i in enumerate(idx):
            for j in idx[ii+1:]:
                if abs(float(ys[i])-float(ys[j])) > 0.2:
                    conc_t += 1
                    if (float(scores[i]) > float(scores[j])) == (float(ys[i]) > float(ys[j])): conc_a += 1
    print(f"[{name}] val(5 unseen opp placements, 30 fresh seeds) | Spearman={sum(sp_list)/len(sp_list):+.3f} conc(>0.2)={conc_a}/{conc_t}({conc_a/max(1,conc_t):.2f}) | Top-1 label win mean={sum(top1)/len(top1):.3f} (random baseline mean={sum(rand)/len(rand):.3f})  per-scenario={[round(x,2) for x in top1]}", flush=True)
    return top1

# ---- Model 1: Original model architecture fine-tuned on clean labels (MSE on logit to target logit) ----
def train_original():
    m = load_model(DEV)
    for p in m.blocks[0].parameters(): p.requires_grad = False
    for p in m.blocks[1].parameters(): p.requires_grad = False
    for p in m.blocks[2].parameters(): p.requires_grad = False
    opt = torch.optim.AdamW([p for p in m.parameters() if p.requires_grad], lr=5e-5, weight_decay=1e-4)
    m.eval()
    with torch.no_grad():
        sc = []
        for st in range(0, len(ys), 64):
            w, _ = m({k: v[st:st+64].to(DEV) for k,v in feats.items()})
            sc.append((w[:,0]-w[:,1]).cpu())
        sc = torch.cat(sc)
    evaluate(sc, "Original UNTRAINED (score = w_win - w_loss)")
    best_top = 0; best_state = None
    for ep in range(25):
        m.train()
        losses = []
        # train one scenario per batch (40 candidates in one forward!)
        for sid in train_sc:
            idx = groups[sid]
            bb = {k: v[idx].to(DEV) for k,v in feats.items()}
            yb = ys[idx].to(DEV)
            w, _ = m(bb)
            s = w[:, 0] - w[:, 1]
            # margin-ranking loss against shuffled pairings + soft MSE to labels
            # pairwise matrix within scenario
            diff = s.unsqueeze(0) - s.unsqueeze(1)  # s_j - s_i? [i,j] = s_i - s_j
            target_pos = (yb.unsqueeze(0) - yb.unsqueeze(1))  # y_j - y_i
            mask = target_pos.abs() > 0.15
            loss_pair = (F.softplus(-diff * target_pos.sign()) * mask).sum() / mask.sum().clamp_min(1)
            # also regression so scale stays bounded
            loss_reg = F.mse_loss(s, (yb - 0.5)*8.0)
            loss = loss_pair + 0.1*loss_reg
            opt.zero_grad(); loss.backward()
            torch.nn.utils.clip_grad_norm_(m.parameters(), 1.0)
            opt.step()
            losses.append(float(loss.item()))
        if (ep+1) % 5 == 0:
            m.eval()
            with torch.no_grad():
                sc = []
                for st in range(0, len(ys), 64):
                    w, _ = m({k: v[st:st+64].to(DEV) for k,v in feats.items()})
                    sc.append((w[:,0]-w[:,1]).cpu())
                sc = torch.cat(sc)
            top = evaluate(sc, f"Original fine-tuned ep {ep+1} (loss {sum(losses)/len(losses):.3f})")
            if sum(top) > best_top:
                best_top = sum(top)
                best_state = {k: v.detach().cpu().clone() for k,v in m.state_dict().items()}
    m.load_state_dict(best_state)
    return m

def train_space():
    sm = SpaceJudge().to(DEV)
    # freeze backbone first 2 blocks
    for p in sm.mod.blocks[0].parameters(): p.requires_grad = False
    for p in sm.mod.blocks[1].parameters(): p.requires_grad = False
    for p in sm.mod.blocks[2].parameters(): p.requires_grad = False
    opt = torch.optim.AdamW([p for p in sm.parameters() if p.requires_grad], lr=8e-5, weight_decay=1e-4)
    best_top = 0; best_state = None
    for ep in range(25):
        sm.train()
        losses = []
        for sid in train_sc:
            idx = groups[sid]
            bb = {k: v[idx].to(DEV) for k,v in feats.items()}
            yb = ys[idx].to(DEV)
            s = sm(bb)
            diff = s.unsqueeze(0) - s.unsqueeze(1)
            target_pos = (yb.unsqueeze(0) - yb.unsqueeze(1))
            mask = target_pos.abs() > 0.15
            loss_pair = (F.softplus(-diff * target_pos.sign()) * mask).sum() / mask.sum().clamp_min(1)
            loss_reg = F.mse_loss(s, (yb - 0.5)*8.0)
            loss = loss_pair + 0.1*loss_reg
            opt.zero_grad(); loss.backward()
            torch.nn.utils.clip_grad_norm_(sm.parameters(), 1.0)
            opt.step()
            losses.append(float(loss.item()))
        if (ep+1) % 5 == 0:
            sm.eval()
            with torch.no_grad():
                sc = []
                for st in range(0, len(ys), 64):
                    sc.append(sm({k: v[st:st+64].to(DEV) for k,v in feats.items()}).cpu())
                sc = torch.cat(sc)
            top = evaluate(sc, f"SpaceJudge (no mean pool) ep {ep+1} (loss {sum(losses)/len(losses):.3f})")
            if sum(top) > best_top:
                best_top = sum(top)
                best_state = {k: v.detach().cpu().clone() for k,v in sm.state_dict().items()}
    sm.load_state_dict(best_state)
    return sm

m1 = train_original()
torch.save(m1.state_dict(), '/Volumes/Code/jcc-ai/scripts/distill/judge_orig_ft.pt')
sm2 = train_space()
torch.save(sm2.state_dict(), '/Volumes/Code/jcc-ai/scripts/distill/judge_space.pt')
