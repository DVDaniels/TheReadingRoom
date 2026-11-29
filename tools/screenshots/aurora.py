import numpy as np
from PIL import Image, ImageFilter
from scipy.ndimage import gaussian_filter, gaussian_filter1d
rng=np.random.default_rng(7)
W,H=1800,1200
HOR=int(H*0.70)          # horizon / lake line
y=np.arange(H)[:,None].astype(float); x=np.arange(W)[None,:].astype(float)
def noise1d(n,scale,amp,seed):
    r=np.random.default_rng(seed).standard_normal(n//scale+4)
    xs=np.arange(n)/scale
    v=np.interp(xs,np.arange(len(r)),gaussian_filter1d(r,1.2))
    return v*amp
# sky gradient
t=np.clip(y/HOR,0,1)
top=np.array([4,6,18]); mid=np.array([8,22,40]); low=np.array([14,46,58])
sky=np.where(t[...,None]<0.6, top+(mid-top)*(t[...,None]/0.6), mid+(low-mid)*((t[...,None]-0.6)/0.4))
sky=np.broadcast_to(sky,(H,W,3)).astype(float).copy()
# stars
img=sky
n=2600
sx=rng.integers(0,W,n); sy=rng.integers(0,HOR-5,n); sb=rng.random(n)**3
star=np.zeros((H,W))
star[sy,sx]=sb*255
star=gaussian_filter(star,0.6)*3.2
for big in range(40):
    cx,cy=rng.integers(0,W),rng.integers(0,int(HOR*0.8))
    star[cy,cx]+=255*rng.uniform(1.5,3)
star=gaussian_filter(star,0.7)
img+= np.clip(star,0,255)[...,None]*np.array([0.9,0.95,1.0])
# aurora: two curtains
def curtain(base_y, amp_y, height, seed, strength, tilt=0.0):
    yb = base_y + noise1d(W,260,amp_y,seed) + noise1d(W,90,amp_y*0.4,seed+1) + (x[0]-W/2)*tilt   # lower edge
    rays = np.clip(noise1d(W,5,1,seed+2)*0.22+noise1d(W,18,1,seed+3)*0.3+1.0,0.45,None)
    rays = gaussian_filter1d(rays,1.0)
    bright = np.clip(noise1d(W,340,1,seed+4)*0.6+0.75,0.08,1.5)
    d = (yb[None,:]-y)             # distance above the lower edge
    hgt = height*(0.75+0.5*np.clip(noise1d(W,300,1,seed+5)*0.5+0.5,0,1))[None,:]
    body = np.where(d>=0, np.exp(-d/(hgt*0.45)) , np.exp(-(d/10.0)**2))   # sharp-ish lower edge
    inten = body*rays[None,:]*bright[None,:]*strength
    frac = np.clip(d/hgt,0,1.5)
    green=np.array([60,255,140]); teal=np.array([40,220,190]); pink=np.array([200,70,190])
    col = green[None,None,:]*(1-np.clip(frac*1.4,0,1))[...,None] + pink[None,None,:]*np.clip(frac*1.4-0.4,0,1)[...,None]*0.9 + teal[None,None,:]*0.15
    return inten[...,None]*col
a = curtain(HOR*0.60, 110, 300, 11, 1.0, tilt=-0.12) + curtain(HOR*0.34, 70, 200, 23, 0.4, tilt=0.05)
a = gaussian_filter(a,(4,1.6,0))
a[HOR:]=0
img = img + a*0.95
# glow haze near horizon
haze = np.exp(-((HOR-y)/90.0)**2)*(y<HOR)
img += haze[...,None]*np.array([10,40,35])
# lake reflection
refl = img[HOR-1:2*HOR-H-1:-1] if False else img[HOR-(H-HOR):HOR][::-1]
refl = gaussian_filter(refl,(9,3,0))*0.5 + np.array([2,6,10])
ripple = (np.sin(np.arange(H-HOR)[:,None]*0.9 + noise1d(W,40,3,99)[None,:])*0.06+0.94)
img[HOR:] = refl*ripple[...,None]
# shore + trees silhouette
sil = np.zeros((H,W),bool)
ridge = HOR - (12 + noise1d(W,300,14,5) + noise1d(W,60,5,6)).clip(0)
sil |= (y>ridge[None,:]) & (y<HOR+4)
xs=0
while xs<W:
    hgt = rng.uniform(30,110) if rng.random()<0.8 else rng.uniform(110,180)
    if 600<xs<1250: hgt*=0.5
    wid = hgt*rng.uniform(0.22,0.3)
    cx = xs; top = ridge[min(int(cx),W-1)]-hgt
    yy = np.arange(int(top), HOR+4)
    for yv in yy:
        f=(yv-top)/hgt
        half = wid*0.5*f*(0.85+0.15*np.sin(f*40))
        x0=int(max(cx-half,0)); x1=int(min(cx+half+1,W))
        if 0<=yv<H: sil[yv,x0:x1]=True
    xs += rng.uniform(8,26) if not (600<xs<1250) else rng.uniform(25,70)
silf = gaussian_filter(sil.astype(float),0.8)
# reflect silhouette faintly
rs = silf[HOR-(H-HOR):HOR][::-1]
img[HOR:] *= (1-0.85*gaussian_filter(rs,(6,2)))[...,None]
img *= (1-silf)[...,None]; img += silf[...,None]*np.array([2,4,6])
# grain + vignette
img += rng.normal(0,2.2,img.shape)
vx=(x-W/2)/(W/2); vy=(y-H/2)/(H/2)
img *= (1-0.28*(vx**2+vy**2)*0.6)[...,None]
im=Image.fromarray(np.clip(img,0,255).astype(np.uint8))
im.save(str(__import__('pathlib').Path(__file__).parent / 'pics' / 'aurora.jpg'),quality=88)
