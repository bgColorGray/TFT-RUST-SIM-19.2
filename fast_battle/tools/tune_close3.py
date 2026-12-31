import json, math, os, subprocess
os.environ['FAST_DATA']='/root/fast_battle/data/fast_data.json'
os.environ['LD_PRELOAD']='/usr/lib/x86_64-linux-gnu/libjemalloc.so.2'
BIN='/root/fast_battle/bin/sim_fast_f3'
ex_close={json.loads(l)['id']:(json.loads(l)['win'], json.loads(l)['margin']) for l in open('/root/fast_battle/results/close_exact.jsonl')}
ex_688={json.loads(l)['id']:(json.loads(l)['win'], json.loads(l)['margin']) for l in open('/root/fast_battle/results/exact_stream.jsonl')}

def run(jf, out, p):
    env=dict(os.environ); env['FB_PARAMS']=json.dumps(p)
    subprocess.run([BIN,'serve',jf,out,'4','32,34,36,38'],env=env,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,check=True)
    return {json.loads(l)['id']:(json.loads(l)['win'],json.loads(l)['margin']) for l in open(out)}

def loss(fa, ex):
    s=0; mae=0; b=0
    for k,(ew,em) in ex.items():
        if k not in fa: continue
        fw,fm=fa[k]
        d=fm-em
        s+=math.sqrt(d*d+0.04)
        mae+=abs(fw-ew); b+=fw-ew
    n=len(ex)
    return s/n, mae/n, b/n

p={'FB_SKILL_SCALE':1.0,'FB_TANK_MANA_RATE':0.03,'FB_MOVE_SCALE':1.0,'FB_AA_MANA_MULT':1.0}
base = loss(run('/root/fast_battle/results/close_positions.jsonl','/tmp/o.jsonl',p), ex_close)
best_loss=base[0] + 0.5*base[1]
print('init close loss:', base, 'params:', p)
for k, vals in [('FB_SKILL_SCALE',[0.85,1.0,1.15,1.3]),('FB_TANK_MANA_RATE',[0.01,0.02,0.03,0.05]),('FB_MOVE_SCALE',[0.8,1.0,1.25]),('FB_AA_MANA_MULT',[0.7,1.0,1.3])]:
    bv=p[k]
    for v in vals:
        t=dict(p); t[k]=v
        l=loss(run('/root/fast_battle/results/close_positions.jsonl','/tmp/o.jsonl',t), ex_close)
        obj=l[0]+0.5*l[1] + 0.3*abs(t[k]/p.get(k,1)-1)*0 + 0.2*((v-k0[k])**2 if False else 0)
        # regularize deviation from initial by tiny quadratic penalty scaled relative to loss
        reg=0.05*((v-{'FB_SKILL_SCALE':1.0,'FB_TANK_MANA_RATE':0.03,'FB_MOVE_SCALE':1.0,'FB_AA_MANA_MULT':1.0}[k])/({'FB_SKILL_SCALE':0.3,'FB_TANK_MANA_RATE':0.03,'FB_MOVE_SCALE':0.3,'FB_AA_MANA_MULT':0.3}[k]))**2
        if obj+reg < best_loss - 1e-4:
            best_loss=obj+reg; bv=v
    p[k]=bv
fa_c=run('/root/fast_battle/results/close_positions.jsonl','/tmp/oc.jsonl',p)
fa_6=run('/root/fast_battle/results/jobs_flat.jsonl','/tmp/o6.jsonl',p)
print('TUNED params:', json.dumps(p))
print('close loss:', loss(fa_c, ex_close), '688 loss:', loss(fa_6, ex_688))
json.dump(p, open('/root/fast_battle/results/close3_params.json','w'))
