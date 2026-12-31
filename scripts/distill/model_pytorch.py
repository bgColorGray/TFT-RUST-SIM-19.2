"""Equivalent PyTorch reimplementation of model.rs FightModel (tch weights) for CUDA/MPS/CPU benchmarking."""
import json, math, sys, time
import numpy as np
import torch
import torch.nn as nn
import torch.nn.functional as F

HERE = sys.argv[1] if len(sys.argv) > 1 else "."
N = 2048
U, T, A, C = 56, 40, 12, 20  # MAX_UNITS*2, MAX_TRAITS*2, MAX_AUGMENTS*2, MAX_CHARMS*2

def load_i64(name, shape):
    a = np.fromfile(f"{HERE}/{name}.i64", dtype="<i8").reshape(shape)
    return torch.from_numpy(a.copy())

def load_f32(name, shape):
    a = np.fromfile(f"{HERE}/{name}.f32", dtype="<f4").reshape(shape)
    return torch.from_numpy(a.copy())

B = {
    "champ": load_i64("champ", (N, U)),
    "star": load_i64("star", (N, U)),
    "cost": load_i64("cost", (N, U)),
    "hex": load_i64("hex", (N, U)),
    "items": load_i64("items", (N, U, 3)),
    "unit_traits": load_i64("unit_traits", (N, U, 3)),
    "traits": load_i64("traits", (N, T)),
    "augments": load_i64("augments", (N, A)),
    "charms": load_i64("charms", (N, C)),
    "encounter": load_i64("encounter", (N,)),
    "unit_num": load_f32("unit_num", (N, U, 43)),
    "unit_valid": load_f32("unit_valid", (N, U)),
    "trait_num": load_f32("trait_num", (N, T, 16)),
    "trait_valid": load_f32("trait_valid", (N, T)),
    "fight": load_f32("fight", (N, 44)),
}
cfg = json.load(open(f"{HERE}/model_cfg.json"))["config"]
D = cfg["d"]; HEADS = cfg["heads"]; DMAX = 30
RELATIONS = 2 * 15 * 13 * 2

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

model = FightModel()
def load_st(path):
    import struct
    raw = open(path, "rb").read()
    hlen = struct.unpack("<Q", raw[:8])[0]
    hdr = json.loads(raw[8:8+hlen])
    out = {}
    for k, v in hdr.items():
        if k == "__metadata__": continue
        off0, off1 = v["data_offsets"]
        buf = raw[8+hlen+off0 : 8+hlen+off1]
        arr = np.frombuffer(buf, dtype=np.float32).reshape(v["shape"])
        out[k] = torch.from_numpy(arr.copy())
    return out
sd = load_st(f"{HERE}/weights.safetensors")
mapped = {}
for k, v in sd.items():
    parts = k.split(".")
    if k.startswith("block"):
        nk = parts[0].replace("block", "blocks.") + "." + ".".join(parts[1:])
    elif k.startswith("trait."): nk = "traits." + k.split(".", 1)[1]
    elif k.startswith("global."): nk = "global_lin." + k.split(".", 1)[1]
    elif k.startswith("head_dmg."): nk = "head_damage." + k.split(".", 1)[1]
    elif k.startswith(("head_course.", "head_left.", "head_seconds.", "head_unit.")): continue
    else: nk = k
    mapped[nk] = v
model.load_state_dict(mapped, strict=True)
model.eval()

def run(dev_name, dtype):
    dev = torch.device(dev_name)
    if dtype == torch.bfloat16:
        model.bfloat16()
    else:
        model.float()
    model.to(dev)
    for bsize in [1, 64, 128, 256, 512, 1024, 2048]:
        idx = torch.arange(bsize, device=dev)
        bb = {k: v[idx].to(dev) for k, v in B.items()}
        with torch.no_grad():
            for _ in range(3): model(bb)
            if dev.type == "cuda": torch.cuda.synchronize()
            t0 = time.perf_counter()
            reps = max(3, min(30, 8192 // bsize))
            for _ in range(reps): w, d = model(bb)
            if dev.type == "cuda": torch.cuda.synchronize()
            if dev.type == "mps": torch.mps.synchronize()
            dt = (time.perf_counter() - t0) / reps
            # extra: copy inputs to device per batch (realistic end-to-end)
            cpu_idx = torch.arange(bsize)
            cpu_b = {k: v[cpu_idx] for k, v in B.items()}
            t1 = time.perf_counter()
            for _ in range(10):
                bb2 = {k: v.to(dev, non_blocking=True) for k, v in cpu_b.items()}
                w, d = model(bb2)
            if dev.type == "cuda": torch.cuda.synchronize()
            if dev.type == "mps": torch.mps.synchronize()
            dt_e2e = (time.perf_counter() - t1) / 10
        wn = F.softmax(w.float(), -1)[:, :2]; dn = F.softmax(d.float(), -1)
        win_p = (wn[:, 0] / (wn[:, 0] + wn[:, 1]).clamp_min(1e-9)).cpu().numpy()
        print(f"{dev_name} {str(dtype)[6:]} batch {bsize:4d}: compute {bsize/dt:9.0f} f/s ({dt*1000:6.2f} ms/batch), +H2D copy {bsize/dt_e2e:9.0f} f/s | win[:3]={[round(float(x),4) for x in win_p[:3]]}")
    model.float()

if __name__ == "__main__":
    # CPU reference check on 256 (small, fast)
    model.float().eval()
    with torch.no_grad():
        # use cudnn/attention on CPU for 256: keep threads limited and run only parity, skip full sweep
        torch.set_num_threads(8)
        w, d = model({k: v[:256] for k, v in B.items()})
        wn = F.softmax(w.float(), -1); dn = F.softmax(d.float(), -1)
        win_p = (wn[:, 0] / (wn[:, 0] + wn[:, 1]).clamp_min(1e-9)).numpy()
    ref = json.load(open(f"{HERE}/ref_cpu_256.json"))
    dw = max(abs(float(win_p[i]) - ref[i][0]) for i in range(256))
    print(f"PARITY PyTorch CPU vs Rust CPU (256 fights): max |win diff|={dw:.6f}", flush=True)
    model.float()
    if torch.cuda.is_available():
        torch.backends.cuda.matmul.allow_tf32 = True
        torch.backends.cudnn.allow_tf32 = True
        print(f"GPU device: {torch.cuda.get_device_name(0)}, torch {torch.__version__}", flush=True)
        for dt_name, dtype in [("fp32", torch.float32), ("tf32", torch.float32), ("bf16", torch.bfloat16)]:
            m2 = FightModel()
            sd_use = {k: (v.bfloat16() if dtype == torch.bfloat16 else v.float()) for k, v in sd.items() if not k.startswith(("head_course", "head_left", "head_seconds", "head_unit"))}
            def mapk(k):
                if k.startswith("block"):
                    parts = k.split(".")
                    return parts[0].replace("block", "blocks.") + "." + ".".join(parts[1:])
                for x, y in [("trait.", "traits."), ("global.", "global_lin."), ("head_dmg.", "head_damage.")]:
                    if k.startswith(x): return y + k[len(x):]
                return k
            m2.load_state_dict({mapk(k): v for k, v in sd_use.items()}, strict=True)
            m2 = m2.bfloat16() if dtype == torch.bfloat16 else m2.float()
            m2.eval().cuda()
            for bsize in [1, 64, 128, 256, 512, 1024, 2048]:
                bb = {k: v[:bsize].cuda() for k, v in B.items()}
                with torch.no_grad():
                    for _ in range(5): m2(bb)
                    torch.cuda.synchronize()
                    t0 = time.perf_counter()
                    reps = max(10, min(50, 16384 // bsize))
                    for _ in range(reps): m2(bb)
                    torch.cuda.synchronize()
                    dt = (time.perf_counter() - t0) / reps
                    cpu_b = {k: v[:bsize] for k, v in B.items()}
                    t1 = time.perf_counter()
                    for _ in range(20):
                        bb2 = {k: v.cuda(non_blocking=True) for k, v in cpu_b.items()}
                        m2(bb2)
                    torch.cuda.synchronize()
                    dt_e2e = (time.perf_counter() - t1) / 20
                    w, d = m2(bb)
                wn = F.softmax(w.float(), -1)[:, :2]
                wp = (wn[:, 0] / (wn[:, 0] + wn[:, 1]).clamp_min(1e-9)).cpu().numpy()
                maxdw = max(abs(float(wp[j]) - ref[j][0]) for j in range(min(bsize, 256)))
                print(f"4090 {dt_name:4s} batch {bsize:4d}: compute {bsize/dt:9.0f} f/s ({dt*1000:6.2f} ms), +H2D {bsize/dt_e2e:9.0f} f/s | max|win-ref|({min(bsize,256)})={maxdw:.5f}", flush=True)
            del m2
            torch.cuda.empty_cache()
