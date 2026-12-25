"""1.4.5 store set (Dec 20, 2026): bigger headlines you can read in search results, a bigger screen, and
light (paper) and green frames taking turns so the first three pictures don't blur together.
Needs out/<device>-s*.png from today-shots.sh, s10 (Fellow readers, readers-blogroll mock) and iphone-s11 (the person page
shot tall and cropped below the Café header; iPad uses s3); shot 6 reuses the 1.4.4 "Written by people" poster."""
import sys, pathlib, shutil
KIT = pathlib.Path(__file__).resolve().parent; REPO = KIT.parents[1]
sys.path.insert(0, str(KIT)); import frame
from playwright.sync_api import sync_playwright
b64 = frame.b64
FONTS = frame.b64(frame.FONTS / 'newsreader-latin-opsz-normal.woff2'), frame.b64(frame.FONTS / 'geist-latin-500-normal.woff2')
OUT = pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else REPO / 'appstore/1.4.5/screenshots'; OUT.mkdir(parents=True, exist_ok=True)
POSTER = REPO / 'appstore/1.4.4/screenshots'
PILLS = '<div class="pills"><span>No algorithm</span><span>No ads</span><span>No account</span></div>'
# (raw shot, mac raw shot, look, headline, line under it, extra)
SHOTS = [
    ('s8', 's2', 'paper', 'Leave social media.<br>Keep the people.', 'Real people writing on their own blogs, in one feed.', PILLS),
    ('s6', 's6', 'green', 'Your morning, written by people', 'The newest posts from the people you read.', ''),
    ('s1', 's1', 'paper', 'A neighborhood, not a timeline', "See who's around today and what they're talking about.", ''),
    ('s4', 's4', 'green', 'Your favorite sites, no pop-ups', 'No ads, no cookie banners, no autoplay. Just the words and the pictures.', ''),
    ('s10', 's10', 'paper', 'Meet fellow readers', 'A blogroll of people who read here too. Follow one, or everyone.', ''),
    (None, None, 'poster', '', '', ''),  # 1.4.4 poster
    ('s11', 's3', 'paper', 'A page for each person', 'Their posts, their replies and webmentions. The fediverse, instead of social media.', ''),
    ('s5', 's5', 'green', 'Email from people first', 'Newsletters to one side, flags and folders kept on your mail server.', ''),
]
BASE = """
@font-face { font-family: N; src: url(data:font/woff2;base64,%s); font-weight: 200 800; }
@font-face { font-family: G; src: url(data:font/woff2;base64,%s); font-weight: 500; }
html,body { margin:0; width:%dpx; height:%dpx; overflow:hidden; }
body { position:relative; }
body.green { background: linear-gradient(170deg, #158a6e 0%%, #0f6551 100%%); color:#fff; }
body.paper { background: linear-gradient(170deg, #f7f2e7 0%%, #ece4d2 100%%); color:#10392f; }
.cap { position:absolute; text-align:center; }
h1 { text-wrap: balance; font-family:N; font-weight:600; letter-spacing:-0.8px; margin:0; }
p { text-wrap: balance; font-family:G; font-weight:500; margin:0 auto; opacity:.85; }
.pills { margin-top:14px; } .pills span { display:inline-block; font-family:G; font-weight:500; border-radius:99px; margin:0 3px; }
body.paper .pills span { background:#10392f; color:#f7f2e7; } body.green .pills span { background:rgba(255,255,255,.16); color:#fff; }
.dev { position:absolute; left:50%%; transform:translateX(-50%%); background:#0b1f1a; box-shadow: 0 30px 60px rgba(0,0,0,.30), 0 0 0 1.5px rgba(255,255,255,.12); }
.dev img { display:block; width:100%%; }
.bar { height:30px; background:#e9ecee; border-radius:12px 12px 0 0; display:flex; gap:8px; align-items:center; padding-left:14px; }
.bar i { width:12px; height:12px; border-radius:50%%; display:block; }
"""
LAYOUT = {  # cap top, h1 size, p size, pills size, device top, device width, radius, padding, image radius
    'iphone': dict(W=430, H=932, sc=3, cap='top:52px;left:22px;right:22px', h1=47, p=18, pill=15, top=262, dw=372, r=48, pad=10, ir=39),
    'ipad': dict(W=1366, H=1024, sc=2, cap='top:40px;left:60px;right:60px', h1=60, p=22, pill=17, top=228, dw=1080, r=34, pad=14, ir=20),
    'mac': dict(W=1440, H=900, sc=2, cap='top:36px;left:60px;right:60px', h1=56, p=21, pill=16, top=210, dw=1200, r=12, pad=0, ir=0),
}
def page(dev, raw, look, h, line, extra):
    L = LAYOUT[dev]
    css = BASE % (FONTS[0], FONTS[1], L['W'], L['H'])
    css += f""".cap{{{L['cap']}}} h1{{font-size:{L['h1'] - (5 if extra else 0)}px;line-height:1.04;margin-bottom:12px}} p{{font-size:{L['p']}px;line-height:1.35;max-width:{'360' if dev=='iphone' else '820'}px}}
.pills span{{font-size:{L['pill']}px;padding:7px 14px}}
.dev{{top:{L['top'] + (78 if extra and dev=='iphone' else 40 if extra else 0)}px;width:{L['dw']}px;border-radius:{L['r']}px;padding:{L['pad']}px}} .dev img{{border-radius:{L['ir']}px}}"""
    if dev == 'mac': css += '.dev{background:#fff}'
    bar = '<div class="bar"><i style="background:#ff5f57"></i><i style="background:#febc2e"></i><i style="background:#28c840"></i></div>' if dev == 'mac' else ''
    img = b64(KIT / 'out' / f'{dev}-{raw}.png')
    return f'<style>{css}</style><body class="{look}"><div class="cap"><h1>{h}</h1><p>{line}</p>{extra}</div><div class="dev">{bar}<img src="data:image/png;base64,{img}"></div></body>'
with sync_playwright() as pw:
    b = pw.chromium.launch()
    for dev, L in LAYOUT.items():
        pg = b.new_page(viewport={'width': L['W'], 'height': L['H']}, device_scale_factor=L['sc'])
        for k, (raw, macraw, look, h, line, extra) in enumerate(SHOTS, 1):
            if look == 'poster':
                shutil.copy(POSTER / f'{dev}-1.png', OUT / f'{dev}-{k}.png'); continue
            pg.set_content(page(dev, macraw if dev == 'mac' else raw, look, h, line, extra))
            pg.wait_for_timeout(300); pg.screenshot(path=str(OUT / f'{dev}-{k}.png'))
    b.close()
