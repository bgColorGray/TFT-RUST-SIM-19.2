"""Positioning Policy+Value model distilled from simulator + hill-climb teacher.
Encodes opponent board with fixed positions + our units' identities (position-agnostic),
outputs per-home-slot position logits over 28 hexes (rows 0..3, cols 0..6) + scalar value estimate.
"""
import json, math, struct
import numpy as np
import torch
import torch.nn as nn
import torch.nn.functional as F

HERE = "/Volumes/Code/jcc-ai/third_party/TFT-FIGHT-MODEL-19.2/model"
cfg = json.load(open(f"{HERE}/model.json"))["config"]
D = cfg["d"]; HEADS = cfg["heads"]; LAYERS = cfg["layers"]; FF = cfg["ff"]
N_CHAMP = cfg["n_champions"]; N_ITEM = cfg["n_items"]; N_TRAIT = cfg["n_traits"]; N_AUG = cfg["n_augments"]
RELATIONS = 2 * 15 * 13 * 2

class Block(nn.Module):
    def __init__(self, d=D, heads=HEADS, ff=FF):
        super().__init__()
        self.ln1 = nn.LayerNorm(d); self.qkv = nn.Linear(d, 3*d); self.proj = nn.Linear(d, d)
        self.ln2 = nn.LayerNorm(d); self.ff1 = nn.Linear(d, ff); self.ff2 = nn.Linear(ff, d)
        self.near = nn.Embedding(RELATIONS, heads)
        self.heads = heads
    def forward(self, x, empty_mask, near):
        b, t, d = x.shape
        qkv = self.qkv(self.ln1(x)).view(b, t, 3, self.heads, d // self.heads).permute(2, 0, 3, 1, 4)
        mask = near.masked_fill(empty_mask, float("-inf"))
        o = F.scaled_dot_product_attention(qkv[0], qkv[1], qkv[2], attn_mask=mask)
        o = o.transpose(1, 2).contiguous().view(b, t, d)
        x = x + self.proj(o)
        return x + self.ff2(F.gelu(self.ff1(self.ln2(x))))

def relation(head_hex, head_side, token_hex, token_side):
    # head_hex: [B, Hh], token_hex: [B, Ht]; relative geometry computed pairwise (cheap, H is tiny)
    rh = head_hex // 7; ch = head_hex % 7
    rt = token_hex // 7; ct = token_hex % 7
    gr = rh.unsqueeze(2) - rt.unsqueeze(1)
    gc = ch.unsqueeze(2) - ct.unsqueeze(1)
    same = (head_side.unsqueeze(2) == token_side.unsqueeze(1)).long()
    return ((rh.unsqueeze(2).remainder(2) * 15 + gr + 7) * 13 + gc + 6) * 2 + same

class PositioningPolicy(nn.Module):
    """Two-stream encoder: opponent tokens carry (piece, star, cost, hex, item, trait) + home tokens carry piece identity only.
    Policy head: cross-attend (or concat global context) from home tokens to global summary -> 28 logits per home token.
    """
    def __init__(self, n_home_slots=10, d=D, heads=HEADS, layers=LAYERS, ff=FF):
        super().__init__()
        self.n_home = n_home_slots; self.d = d
        self.champ = nn.Embedding(N_CHAMP, d); self.item = nn.Embedding(N_ITEM, d)
        self.unit_trait = nn.Embedding(N_TRAIT, d)
        self.star = nn.Embedding(5, d); self.cost = nn.Embedding(7, d)
        self.hex = nn.Embedding(56, d); self.side = nn.Embedding(2, d); self.kind = nn.Embedding(3, d)
        self.unit_num = nn.Linear(43, d)
        self.trait_emb = nn.Embedding(N_TRAIT, d); self.trait_num = nn.Linear(16, d)
        self.global_lin = nn.Linear(44, d); self.encounter = nn.Embedding(cfg["n_encounters"], d)
        self.blocks = nn.ModuleList([Block(d, heads, ff) for _ in range(layers)])
        self.ln_f = nn.LayerNorm(d)
        self.policy_head = nn.Sequential(nn.Linear(2*d, d), nn.GELU(), nn.Linear(d, 28))
        self.value_head = nn.Linear(2*d, 3)  # win, loss, draw logits
        # candidate score head: scores an explicit candidate placement (needed for pairwise ranking / re-ranking variant)
        self.slot_emb = nn.Embedding(n_home_slots, d)

    def encode(self, b):
        n = b["champ"].shape[0]
        dev = b["champ"].device
        U = 2 * self.n_home
        n_home = self.n_home  # allow up to n_home per side
        # token hex: for home tokens use neutral hex (only in cross-attn key pos later); for opponent use real hex
        home_n = self.n_home
        home_slice = slice(0, home_n)
        opp_slice = slice(home_n, 2*home_n)
        side_u = torch.tensor([0]*home_n + [1]*home_n, device=dev).unsqueeze(0).expand(n, U)
        side_s = torch.tensor([0]*self.n_home + [1]*self.n_home, device=dev)
        def summed(e, ids): return (e(ids) * (ids != 0).float().unsqueeze(-1)).sum(2)
        units = (self.champ(b["champ"]) + self.star(b["star"]) + self.cost(b["cost"]) + self.hex(b["hex"])
                 + self.side(side_u) + summed(self.item, b["items"]) + summed(self.unit_trait, b["unit_traits"])
                 + self.unit_num(b["unit_num"]) + self.kind.weight[1].unsqueeze(0))
        # trait tokens (opponent only + global): place at hex 0, side 1
        traits = self.trait_emb(b["traits"]) + self.side.weight[1] + self.trait_num(b["trait_num"]) + self.kind.weight[2]
        fight = self.global_lin(b["fight"]) + self.kind.weight[0]
        h = torch.cat([fight.unsqueeze(1), units, traits], 1)
        tok_hex = torch.cat([
            torch.full((n, 1), 0, dtype=torch.long, device=dev),
            b["hex"],
            torch.full((n, b["traits"].shape[1]), 0, dtype=torch.long, device=dev),
        ], 1)
        tok_side = torch.cat([
            torch.zeros(n, 1, dtype=torch.long, device=dev),
            side_u,
            torch.ones(n, b["traits"].shape[1], dtype=torch.long, device=dev),
        ], 1)
        valid = torch.cat([torch.ones(n, 1, device=dev), b["unit_valid"], b["trait_valid"]], 1)
        empty = (valid == 0).view(n, 1, 1, -1)
        for blk in self.blocks:
            rel = relation(tok_hex, tok_side, tok_hex, tok_side)
            near = blk.near(rel).permute(0, 3, 1, 2)
            h = blk(h, empty, near)
        h = self.ln_f(h)
        # global summary: pooled away units + fight token + away mean
        on_a = b["unit_valid"][:, home_n:].unsqueeze(-1)
        away_mean = (h[:, 1+home_n:1+2*home_n] * on_a).sum(1) / on_a.sum(1).clamp_min(1.0)
        global_ctx = h[:, 0]
        return h, global_ctx, away_mean

    def forward_policy(self, b):
        h, g, away_mean = self.encode(b)
        ctx = away_mean.unsqueeze(1).expand(-1, self.n_home, -1)
        home_tok = h[:, 1:1+self.n_home] + self.slot_emb(torch.arange(self.n_home, device=b["champ"].device)).unsqueeze(0)
        logits = self.policy_head(torch.cat([home_tok, ctx], -1))  # [B, n_home, 28]
        v = self.value_head(torch.cat([g, away_mean], -1))
        return logits, v

def greedy_assign(logits, n_slots):
    """logits [B, S, 28] -> list of assigned (row, col) tuples for first n_slots, non-overlapping (greedy by max confidence)."""
    B, S, _ = logits.shape
    out = []
    for b in range(B):
        used = set(); assigned = [None]*S
        order = sorted(range(S), key=lambda i: -float(torch.max(logits[b, i]).item() - torch.topk(logits[b, i], 2).values[1].item()))
        # simpler: greedy over slots in priority order (highest max prob first)
        for s in order:
            l = logits[b, s].clone()
            for u in used: l[u] = -1e9
            k = int(torch.argmax(l).item())
            used.add(k); assigned[s] = (k // 7, k % 7)
        out.append(assigned)
    return out
