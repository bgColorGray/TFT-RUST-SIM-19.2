import sys, subprocess, glob, os
from PIL import Image, ImageDraw
bv, step = sys.argv[1], float(sys.argv[2])
outdir = f'frames/{bv}'
os.makedirs(outdir, exist_ok=True)
for f in glob.glob(outdir+'/*.jpg'): os.remove(f)
subprocess.run(['ffmpeg','-y','-loglevel','error','-i',f'video/{bv}.mp4','-vf',f'fps=1/{step},scale=568:-1',outdir+'/f_%03d.jpg'],check=True)
frames = sorted(glob.glob(outdir+'/f_*.jpg'))
W=480; cols,rows=4,4; per=cols*rows
for gi in range(0,len(frames),per):
    grp=frames[gi:gi+per]
    im0=Image.open(grp[0]); ratio=W/im0.width; H=int(im0.height*ratio)
    sheet=Image.new('RGB',(cols*W, rows*(H+22)),(20,20,20))
    d=ImageDraw.Draw(sheet)
    for k,fp in enumerate(grp):
        im=Image.open(fp).resize((W,H))
        x=(k%cols)*W; y=(k//cols)*(H+22)
        sheet.paste(im,(x,y+22))
        sec=int((gi+k)*step)
        d.text((x+4,y+4), f"t={sec//60}m{sec%60:02d}s", fill=(255,255,0))
    out=f'{outdir}/sheet_{gi//per}.jpg'
    sheet.save(out, quality=82)
    print(out)
