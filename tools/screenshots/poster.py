"""1.4.4 store set: the "Written by people" poster first, then "Blogs that talk to each other" (out/<device>-s8.png;
the Mac uses the Café conversation, shot as mac-s2 and copied to mac-s8), then the rest of the 1.4.3 set."""
import sys, pathlib, shutil
KIT = pathlib.Path(__file__).resolve().parent; REPO = KIT.parents[1]
sys.path.insert(0, str(KIT)); import frame
from playwright.sync_api import sync_playwright
b64 = frame.b64
css = frame.CSS % (b64(frame.FONTS / 'newsreader-latin-opsz-normal.woff2'), b64(frame.FONTS / 'geist-latin-500-normal.woff2'))
OUT = REPO / 'appstore/1.4.4/screenshots'; OUT.mkdir(parents=True, exist_ok=True)
OLD = REPO / 'appstore/1.4.3/screenshots'
face = lambda i: 'data:image/jpeg;base64,' + b64(KIT / 'pics' / f'face-{i}.jpg')
cards = [(1,'Sarah Mitchell','sarahmitchell.net','The northern lights came out over the lake'),
         (6,'Ben Harlow','benharlow.net','Why I still keep a blogroll'),
         (3,'Emily Carter','emilycarter.blog','My blogroll is a bookshelf'),
         (8,'Amy Parker','amyparker.co','The library put out a table of free seeds')]
CARDCSS = """.c{background:#fff;border-radius:18px;padding:14px 16px;display:flex;gap:12px;align-items:center;box-shadow:0 10px 26px rgba(0,0,0,.18)}
.c img{width:42px;height:42px;border-radius:50%;object-fit:cover;flex:none}
.c b{font-family:G;font-size:13.5px;color:#1b2b27;display:block} .c small{font-family:G;font-size:12px;color:#6b7b77;font-weight:500}
.c div div{font-family:N;font-size:19px;color:#14211e;line-height:1.2;margin-top:3px;font-weight:560}
.faces{display:flex;flex-wrap:wrap;justify-content:center;gap:10px 12px}
.faces img{width:52px;height:52px;border-radius:50%;border:2.5px solid #7fe0c3;object-fit:cover}
.foot span{display:inline-block;background:rgba(255,255,255,.14);border-radius:99px;padding:8px 16px;margin:0 3px;font-family:G;font-size:17px;color:#fff}"""
FACES = ''.join(f'<img src="{face(i)}">' for i in range(1, 11))
LIST = ''.join(f'<div class="c"><img src="{face(i)}"><div><b>{n} <small>· {h}</small></b><div>{t}</div></div></div>' for i,n,h,t in cards)
SUB = "Real writers on their own blogs, in one place. The web isn't dead. You just need a way to find it."
FOOT = '<span>No algorithm</span><span>No ads</span><span>No account</span>'
def poster(dev):
    if dev == 'iphone':
        return f"""<style>{css}{CARDCSS}.cap{{top:70px}} h1{{font-size:54px;line-height:1.02;margin-bottom:16px}}
.faces{{position:absolute;top:288px;left:50%;width:345px;transform:translateX(-50%)}}
.list{{position:absolute;top:432px;left:26px;right:26px;display:flex;flex-direction:column;gap:12px}}
.foot{{position:absolute;bottom:40px;left:0;right:0;text-align:center}}</style>
<div class="cap"><h1>Written by people</h1><p>{SUB}</p></div><div class="faces">{FACES}</div><div class="list">{LIST}</div><div class="foot">{FOOT}</div>"""
    W, H, k = (1366, 1024, 1.25) if dev == 'ipad' else (1440, 900, 1.15)
    return f"""<style>{css}{CARDCSS}html,body{{width:{W}px;height:{H}px}}
.wrap{{position:absolute;inset:0;display:flex;align-items:center;justify-content:center;gap:{int(70*k)}px;zoom:{k}}}
.l{{width:440px;text-align:center;color:#fff}} .l h1{{font-size:64px;line-height:1.02;margin:0 0 18px}} .l p{{font-size:19px;max-width:420px}}
.l .faces{{width:345px;margin:28px auto 26px}} .r{{width:430px;display:flex;flex-direction:column;gap:14px}}</style>
<div class="wrap"><div class="l"><h1>Written by people</h1><p>{SUB}</p><div class="faces">{FACES}</div><div class="foot">{FOOT}</div></div><div class="r">{LIST}</div></div>"""
H2, L2 = 'Blogs that talk to each other', 'When one writer answers another, the whole conversation comes together.'
with sync_playwright() as p:
    b = p.chromium.launch()
    for dev, (W, H, sc) in {'iphone': (430, 932, 3), 'ipad': (1366, 1024, 2), 'mac': (1440, 900, 2)}.items():
        pg = b.new_page(viewport={'width': W, 'height': H}, device_scale_factor=sc)
        pg.set_content(poster(dev)); pg.wait_for_timeout(400); pg.screenshot(path=str(OUT / f'{dev}-1.png'))
        if dev == 'ipad': css2 = frame.WIDE % dict(W=W, H=H, dw=1060, r=34, pad=14, ir=20)
        elif dev == 'mac': css2 = frame.WIDE % dict(W=W, H=H, dw=1180, r=12, pad=0, ir=0) + '.phone{background:#fff}'
        else: css2 = ''
        bar = '<div class="bar"><i style="background:#ff5f57"></i><i style="background:#febc2e"></i><i style="background:#28c840"></i></div>' if dev == 'mac' else ''
        img = b64(KIT / 'out' / f'{dev}-s8.png')
        pg.set_content(f'<style>{css}{css2}</style><div class="cap"><h1>{H2}</h1><p>{L2}</p></div><div class="phone">{bar}<img src="data:image/png;base64,{img}"></div>')
        pg.wait_for_timeout(400); pg.screenshot(path=str(OUT / f'{dev}-2.png'))
        # then the 1.4.3 set, minus its old "Writers answer each other" (4) and "Just the people" (8)
        for new, old in zip(range(3, 9), [1, 2, 3, 5, 6, 7]):
            shutil.copy(OLD / f'{dev}-{old}.png', OUT / f'{dev}-{new}.png')
    b.close()
