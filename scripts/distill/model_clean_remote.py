import json, struct
import numpy as np
import torch
import torch.nn as nn
import torch.nn.functional as F

import os
HERE = os.environ.get("TFT_MODEL_DIR", "/Volumes/Code/jcc-ai/third_party/TFT-FIGHT-MODEL-19.2/model")
cfg = json.load(open(os.environ.get("TFT_MODEL_CFG", f"{HERE}/model.json")))["config"]
D = cfg["d"]; HEADS = cfg["heads"]; FF = cfg["ff"]
RELATIONS = 2 * 15 * 13 * 2
DMAX = 30
U, T, A, C = 56, 40, 12, 20

def emb(n, d): return nn.Embedding(n, d)
def lin(i, o): return nn.Linear(i, o)
def norm(d): return nn.LayerNorm(d)

class Block(nn.Module):
    def __init__(self):
        super().__init__()
        self.ln1 = norm(D); self.qkv = lin(D, 3*D); self.proj = lin(D, D)
        self.ln2 = norm(D); self.ff1 = lin(D, 1536); self.ff2 = lin(1536, D)
        self.near = emb(RELATIONS, HEADS)
    def forward(self, x, empty, near):
        b, t, d = x.shape
        qkv = self.qkv(self.ln1(x)).view(b, t, 3, HEADS, d // HEADS).permute(2, 0, 3, 1, 4)
        mask = near.masked_fill(empty, float("-inf"))
        o = F.scaled_dot_product_attention(qkv[0], qkv[1], qkv[2], attn_mask=mask)
        o = o.transpose(1, 2).contiguous().view(b, t, d)
        x = x + self.proj(o)
        return x + self.ff2(F.gelu(self.ff1(self.ln2(x))))

def relation(hex, side):
    row = hex // 7; col = hex % 7
    gap_r = row.unsqueeze(1) - row.unsqueeze(2)
    gap_c = col.unsqueeze(1) - col.unsqueeze(2)
    same = (side.unsqueeze(1) == side.unsqueeze(2)).long()
    return ((row.unsqueeze(2).remainder(2) * 15 + gap_r + 7) * 13 + gap_c + 6) * 2 + same

class FightModel(nn.Module):
    def __init__(self):
        super().__init__()
        self.champ = emb(cfg["n_champions"], D); self.item = emb(cfg["n_items"], D)
        self.unit_trait = emb(cfg["n_traits"], D); self.star = emb(5, D); self.cost = emb(7, D)
        self.hex = emb(56, D); self.side = emb(2, D); self.kind = emb(5, D)
        self.unit_num = lin(43, D); self.traits = emb(cfg["n_traits"], D); self.trait_num = lin(16, D)
        self.augment = emb(cfg["n_augments"], D); self.charm = emb(cfg["n_charms"], D)
        self.global_lin = lin(44, D); self.encounter = emb(cfg["n_encounters"], D)
        self.blocks = nn.ModuleList([Block() for _ in range(cfg["layers"])])
        self.ln_f = norm(D); self.mlp = lin(3*D, D)
        self.head_win = lin(D, 3); self.head_damage = lin(D, 2*DMAX+1)
    def forward(self, b):
        n = b["champ"].shape[0]
        pdt = self.global_lin.weight.dtype
        b = {k: (v.to(pdt) if v.dtype == torch.float32 else v) for k, v in b.items()}
        dev = b["champ"].device
        side_u = torch.tensor([k // (U // 2) for k in range(U)], device=dev)
        side_t = torch.tensor([k // (T // 2) for k in range(T)], device=dev)
        side_a = torch.tensor([k // (A // 2) for k in range(A)], device=dev)
        side_c = torch.tensor([k // (C // 2) for k in range(C)], device=dev)
        def summed(e, ids): return (e(ids) * (ids != 0).float().unsqueeze(-1)).sum(2)
        def there(ids): return (ids != 0).float().unsqueeze(-1)
        units = (self.champ(b["champ"]) + self.star(b["star"]) + self.cost(b["cost"]) + self.hex(b["hex"])
                 + self.side(side_u) + summed(self.item, b["items"]) + summed(self.unit_trait, b["unit_traits"])
                 + self.unit_num(b["unit_num"]) + self.kind.weight[1])
        traits = self.traits(b["traits"]) + self.side(side_t) + self.trait_num(b["trait_num"]) + self.kind.weight[2]
        enc = b["encounter"].clamp_max(cfg["n_encounters"] - 1)
        fight = self.global_lin(b["fight"]) + self.encounter(enc) * there(b["encounter"]) + self.kind.weight[0]
        h = torch.cat([fight.unsqueeze(1), units, traits,
                       self.augment(b["augments"]) + self.side(side_a) + self.kind.weight[3],
                       self.charm(b["charms"]) + self.side(side_c) + self.kind.weight[4]], 1)
        valid = torch.cat([torch.ones(n, 1, device=dev), b["unit_valid"], b["trait_valid"],
                           (b["augments"] != 0).float(), (b["charms"] != 0).float()], 1)
        empty = (valid == 0).view(n, 1, 1, -1)
        rel = relation(b["hex"], side_u.unsqueeze(0).expand(n, U))
        others = T + A + C
        for blk in self.blocks:
            near = F.pad(blk.near(rel).permute(0, 3, 1, 2), [1, others, 1, others], value=0.0)
            h = blk(h, empty, near)
        h = self.ln_f(h)
        def mean_pool(s):
            on = b["unit_valid"][:, s*28:(s+1)*28].unsqueeze(-1)
            hs = h[:, 1 + s*28 : 1 + (s+1)*28, :]
            return (hs * on).sum(1) / on.sum(1).clamp_min(1.0)
        f = F.gelu(self.mlp(torch.cat([h[:, 0], mean_pool(0), mean_pool(1)], 1)))
        return self.head_win(f) / cfg["win_temperature"], self.head_damage(f)



def load_model(dev="cpu"):
    import struct
    m = FightModel()
    raw = open(os.environ.get("TFT_WEIGHTS", f"{HERE}/weights.safetensors"), "rb").read()
    hlen = struct.unpack("<Q", raw[:8])[0]
    hdr = json.loads(raw[8:8+hlen])
    out = {}
    for k, v in hdr.items():
        if k == "__metadata__" or k.startswith(("head_course", "head_left", "head_seconds", "head_unit")): continue
        o0, o1 = v["data_offsets"]
        arr = np.frombuffer(raw[8+hlen+o0:8+hlen+o1], dtype=np.float32).reshape(v["shape"])
        out[k] = torch.from_numpy(arr.copy())
    mapped = {}
    for k, v in out.items():
        parts = k.split(".")
        if k.startswith("block"):
            nk = parts[0].replace("block", "blocks.") + "." + ".".join(parts[1:])
        elif k.startswith("trait."): nk = "traits." + k.split(".", 1)[1]
        elif k.startswith("global."): nk = "global_lin." + k.split(".", 1)[1]
        elif k.startswith("head_dmg."): nk = "head_damage." + k.split(".", 1)[1]
        else: nk = k
        mapped[nk] = v
    m.load_state_dict(mapped, strict=True)
    m.to(dev)
    return m

def load_features(prefix):
    meta = json.load(open(f"{prefix}.meta.json"))
    i64 = np.fromfile(f"{prefix}.i64", dtype="<i8")
    f32 = np.fromfile(f"{prefix}.f32", dtype="<f4")
    U, T, A, C = meta["UNITS"], meta["TRAITS"], meta["AUGMENTS"], meta["CHARMS"]
    i64_per = U*4 + U*3*2 + T + A + C + 1
    f32_per = U*meta["unit_num"] + U + T*meta["trait_num"] + T + meta["fight"]
    i64 = i64.reshape(meta["n"], i64_per)
    f32 = f32.reshape(meta["n"], f32_per)
    def take_i(off, *shape):
        sz = int(np.prod(shape))
        arr = torch.from_numpy(i64[:, off:off+sz].reshape((meta["n"], *shape)).copy())
        return arr, off+sz
    def take_f(off, *shape):
        sz = int(np.prod(shape))
        arr = torch.from_numpy(f32[:, off:off+sz].reshape((meta["n"], *shape)).copy())
        return arr, off+sz
    off = 0; b = {}
    b["champ"], off = take_i(off, U)
    b["star"], off = take_i(off, U)
    b["cost"], off = take_i(off, U)
    b["hex"], off = take_i(off, U)
    b["items"], off = take_i(off, U, 3)
    b["unit_traits"], off = take_i(off, U, 3)
    b["traits"], off = take_i(off, T)
    b["augments"], off = take_i(off, A)
    b["charms"], off = take_i(off, C)
    b["encounter"], off = take_i(off, 1); b["encounter"] = b["encounter"].reshape(-1)
    off = 0
    b["unit_num"], off = take_f(off, U, meta["unit_num"])
    b["unit_valid"], off = take_f(off, U)
    b["trait_num"], off = take_f(off, T, meta["trait_num"])
    b["trait_valid"], off = take_f(off, T)
    b["fight"], off = take_f(off, meta["fight"])
    return b
