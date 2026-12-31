import json, math
names=json.load(open('candidate_names.json'))
model=[json.loads(l)['win'] for l in open('model_candidates_out.jsonl')]
sim={}
for l in open('sim_candidates_out.tsv'):
    li,id_,w0,w1,w2=l.split('\t'); id_=id_.strip()
    sim[li]={'id':id_,'home':int(w0),'away':int(w1),'draw':int(w2)}
def ranks(xs):
    order=sorted(range(len(xs)), key=lambda i: xs[i])
    r=[0.0]*len(xs); i=0
    while i<len(order):
        j=i
        while j+1<len(order) and xs[order[j+1]]==xs[order[i]]: j+=1
        avg=(i+j)/2+1
        for k in range(i,j+1): r[order[k]]=avg
        i=j+1
    return r
def pearson(a,b):
    n=len(a); ma=sum(a)/n; mb=sum(b)/n
    num=sum((x-ma)*(y-mb) for x,y in zip(a,b)); da=math.sqrt(sum((x-ma)**2 for x in a)); db=math.sqrt(sum((y-mb)**2 for y in b))
    return num/(da*db) if da and db else float('nan')
rows=[]
for i,(nm,m) in enumerate(zip(names,model)):
    s=sim[str(i)]; n=s['home']+s['away']+s['draw']; wr=s['home']/n
    rows.append((nm,m,wr,s['home'],s['away'],s['draw']))
print(f"{'candidate':24s} {'model':>6s} {'sim_win':>7s}  (home/away/draw)")
for nm,m,wr,h,a,d in rows:
    print(f"{nm:24s} {m:6.3f} {wr:7.3f}  {h}/{a}/{d}")
sp=pearson(ranks([r[1] for r in rows]), ranks([r[2] for r in rows]))
print('\nSpearman rho =', round(sp,3), ' (N=%d candidates, 30 seeds each)'%len(rows))
# permutation p-value
import random
random.seed(0); obs=sp; cnt=0; xs=[r[1] for r in rows]; ys=[r[2] for r in rows]
for _ in range(20000):
    random.shuffle(ys)
    if abs(pearson(ranks(xs),ranks(ys)))>=abs(obs)-1e-12: cnt+=1
print('permutation two-sided p ≈', cnt/20000)
top_model=max(rows,key=lambda r:r[1]); top_sim=max(rows,key=lambda r:r[2])
print('model best:', top_model[0], f'model {top_model[1]:.3f} sim {top_model[2]:.3f}')
print('sim   best:', top_sim[0], f'model {top_sim[1]:.3f} sim {top_sim[2]:.3f}')
# top-5 overlap
mt=[r[0] for r in sorted(rows,key=lambda r:-r[1])[:5]]; st=[r[0] for r in sorted(rows,key=lambda r:-r[2])[:5]]
print('model top5:', mt); print('sim   top5:', st); print('overlap:', len(set(mt)&set(st)), '/5')
