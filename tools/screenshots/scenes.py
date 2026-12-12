"""Made-up pictures for the sample posts in the screenshots (Dec 12, 2026: "use more interesting images").
Flat, colourful editorial-style scenes drawn with numpy + PIL, so nothing here is someone else's photo.
Run: python3 scenes.py  -> pics/<name>.jpg (1200 x 800)"""
import numpy as np, pathlib, math
from PIL import Image, ImageDraw, ImageFilter
from scipy.ndimage import gaussian_filter1d

W, H = 1200, 800
OUT = pathlib.Path(__file__).parent / 'pics'
Y = np.arange(H)[:, None].astype(float); X = np.arange(W)[None, :].astype(float)

def c(h): h = h.lstrip('#'); return np.array([int(h[i:i + 2], 16) for i in (0, 2, 4)], float)

def grad(stops, h=H, w=W, axis=0):
    """Vertical gradient through [(t, '#hex'), ...]"""
    t = (np.arange(h) / (h - 1))[:, None] if axis == 0 else (np.arange(w) / (w - 1))[None, :]
    out = np.zeros((h, w, 3))
    ts = [s[0] for s in stops]; cs = [c(s[1]) for s in stops]
    for ch in range(3):
        out[..., ch] = np.interp(np.broadcast_to(t, (h, w)), ts, [x[ch] for x in cs])
    return out

def ridge(seed, base, amp, scale, w=W):
    r = np.random.default_rng(seed).standard_normal(w // scale + 4)
    v = np.interp(np.arange(w) / scale, np.arange(len(r)), gaussian_filter1d(r, 1.0))
    return base + v * amp

def fill_below(img, line, col, soft=1.5):
    m = np.clip((Y - line[None, :]) / soft + .5, 0, 1)[..., None]
    img[:] = img * (1 - m) + c(col) * m if isinstance(col, str) else img * (1 - m) + col * m

def glow(img, cx, cy, r, col, strength=1.0, core=None):
    d = np.sqrt((X - cx) ** 2 + (Y - cy) ** 2)
    g = np.exp(-(d / (r * 3)) ** 2)[..., None] * strength
    img[:] = img + (c(col) - img) * np.clip(g, 0, 1) * .55
    if core:
        m = np.clip(r - d + .8, 0, 1)[..., None]
        img[:] = img * (1 - m) + c(core) * m

def grain(img, amt=7, seed=1):
    n = np.random.default_rng(seed).normal(0, amt, (H, W, 1))
    return np.clip(img + n, 0, 255)

def save(img, name, blur=0.4):
    im = Image.fromarray(grain(img).astype('uint8'))
    if blur: im = im.filter(ImageFilter.GaussianBlur(blur))
    im.save(OUT / f'{name}.jpg', quality=88)
    print(name)

def draw(img):  # PIL layer helpers
    im = Image.fromarray(img.astype('uint8')); return im, ImageDraw.Draw(im)

# ------------------------------------------------------------------ scenes
def mountains():
    img = grad([(0, '#2b2a5c'), (.35, '#b2557a'), (.62, '#f39a6b'), (.72, '#ffd59a')])
    glow(img, 760, 470, 60, '#ffe7b0', 1.3, core='#fff2cf')
    layers = [('#8a4b78', 440, 50, 90), ('#6a3b6e', 500, 45, 70), ('#4a2c5e', 560, 40, 60), ('#2f2047', 640, 35, 50), ('#1c1530', 720, 25, 40)]
    for k, (col, base, amp, sc) in enumerate(layers):
        fill_below(img, ridge(10 + k, base, amp, sc), col)
    save(img, 'mountains')

def sea():
    img = grad([(0, '#1f3b73'), (.3, '#7a6aa8'), (.5, '#f0a27a'), (.56, '#ffd27a'), (.5601, '#2b4f7e'), (1, '#0f2240')])
    glow(img, 600, 430, 55, '#ffe0a0', 1.2, core='#fff0c8')
    im, d = draw(img)
    rng = np.random.default_rng(3)
    for k in range(260):  # the sun's path on the water
        y = 455 + k * 1.3 + rng.random() * 3; w = max(8, 140 - k * .3) * rng.uniform(.3, 1)
        x = 600 + rng.normal(0, 18 + k * .25)
        d.line([(x - w / 2, y), (x + w / 2, y)], fill=(255, 214, 140), width=2)
    for k in range(140):  # wave lines
        y = rng.uniform(470, 800); x = rng.uniform(0, W); w = rng.uniform(20, 90)
        d.line([(x, y), (x + w, y)], fill=(70, 110, 160), width=2)
    save(np.array(im, float), 'sea')

def city():
    img = grad([(0, '#0b1030'), (.55, '#2a2160'), (.8, '#7a3a7a'), (1, '#d0607a')])
    rng = np.random.default_rng(5)
    for _ in range(400):
        x, y = rng.uniform(0, W), rng.uniform(0, 380)
        img[int(y), int(x)] = [255, 255, 240]
    im, d = draw(img)
    d.ellipse([930, 90, 1010, 170], fill=(255, 243, 214))
    for layer, (col, top, wmin, wmax, lit) in enumerate([((40, 34, 80), 380, 50, 110, .15), ((22, 20, 48), 470, 60, 140, .35)]):
        x = -20
        while x < W:
            w = rng.uniform(wmin, wmax); h = rng.uniform(0, 260)
            y0 = top - h * (0.6 if layer == 0 else 1)
            d.rectangle([x, y0, x + w, H], fill=col)
            for wy in np.arange(y0 + 14, H - 10, 22):
                for wx in np.arange(x + 10, x + w - 12, 18):
                    if rng.random() < lit:
                        d.rectangle([wx, wy, wx + 8, wy + 11], fill=tuple(int(v) for v in rng.choice([[255, 214, 120], [255, 190, 110], [180, 220, 255]])))
            x += w + rng.uniform(2, 10)
    save(np.array(im, float), 'city')

def autumn():
    img = grad([(0, '#f6d7a7'), (.5, '#f2b880'), (1, '#e48a5c')])
    glow(img, 300, 160, 70, '#fff1c9', 1.0, core='#fff6da')
    im, d = draw(img)
    rng = np.random.default_rng(8)
    rows = [(330, (214, 120, 60), (196, 86, 48), 34), (420, (190, 80, 52), (160, 60, 46), 40), (520, (150, 58, 50), (120, 44, 44), 48), (640, (96, 40, 42), (70, 30, 36), 58)]
    for base, c1, c2, s in rows:
        x = -s
        while x < W + s:
            h = rng.uniform(2.2, 3.6) * s; col = c1 if rng.random() < .55 else c2
            d.polygon([(x, base + s * .6), (x + s * .5, base - h), (x + s, base + s * .6)], fill=col)
            d.rectangle([x + s * .46, base + s * .5, x + s * .54, base + s * .9], fill=(80, 40, 30))
            x += s * rng.uniform(.6, .95)
        d.rectangle([0, base + s * .8, W, H], fill=c2)
    save(np.array(im, float), 'autumn')

def snow():
    img = grad([(0, '#1b2a52'), (.55, '#3c5a8f'), (.62, '#9fb6d8'), (1, '#dfe9f5')])
    fill_below(img, ridge(21, 520, 18, 120), '#cfdced', 3)
    fill_below(img, ridge(22, 610, 14, 160), '#e8f0f8', 3)
    im, d = draw(img)
    # a small cabin with a warm window
    d.rectangle([700, 440, 860, 560], fill=(92, 58, 52)); d.polygon([(680, 445), (780, 370), (880, 445)], fill=(240, 246, 252))
    d.rectangle([740, 480, 780, 520], fill=(255, 200, 110)); d.rectangle([800, 500, 830, 560], fill=(60, 38, 34))
    rng = np.random.default_rng(9)
    for k in range(9):  # pines
        x = 120 + k * 120 + rng.uniform(-30, 30) if k < 5 else 900 + (k - 5) * 80; base = 600 + rng.uniform(-30, 20); s = rng.uniform(40, 70)
        for t in range(3):
            d.polygon([(x - s * (1 - t * .25), base - t * s * .7), (x, base - s * 1.2 - t * s * .7), (x + s * (1 - t * .25), base - t * s * .7)], fill=(30, 62, 70))
            d.polygon([(x - s * .5 * (1 - t * .25), base - s * .7 - t * s * .7), (x, base - s * 1.2 - t * s * .7), (x + s * .5 * (1 - t * .25), base - s * .7 - t * s * .7)], fill=(235, 242, 250))
    for _ in range(700):
        x, y, r = rng.uniform(0, W), rng.uniform(0, H), rng.uniform(1, 3.2)
        d.ellipse([x - r, y - r, x + r, y + r], fill=(255, 255, 255))
    img = np.array(im, float); glow(img, 760, 500, 30, '#ffcf80', .9)
    save(img, 'snow')

def fog():  # misty sunrise over a river
    img = grad([(0, '#f7c9b5'), (.45, '#fbe3c8'), (.6, '#f4d3c4'), (1, '#c9b3c7')])
    glow(img, 840, 300, 50, '#fff4e0', 1.0, core='#fff6ea')
    for k, (col, base, amp) in enumerate([('#d9b9c3', 420, 30), ('#bfa0b6', 480, 26), ('#a1849f', 545, 22)]):
        fill_below(img, ridge(40 + k, base, amp, 60), col, 2)
    fill_below(img, np.full(W, 600.0), '#e6cdd0', 1)
    im, d = draw(img)
    rng = np.random.default_rng(4)
    for _ in range(90):
        y = rng.uniform(610, 800); x = rng.uniform(0, W); w = rng.uniform(30, 160)
        d.line([(x, y), (x + w, y)], fill=(250, 232, 226), width=2)
    d.polygon([(380, 650), (560, 650), (530, 672), (405, 672)], fill=(90, 66, 84)); d.line([(470, 650), (470, 600)], fill=(90, 66, 84), width=3)
    img = np.array(im, float)
    haze = grad([(0, '#ffffff'), (1, '#ffffff')]); m = (0.25 * np.exp(-((Y - 560) / 120) ** 2))[..., None]
    img = img * (1 - m) + haze * m
    save(img, 'fog')

def harbor():
    img = grad([(0, '#253a6b'), (.35, '#5d5f9c'), (.55, '#f08c6e'), (.6, '#ffc07a'), (.6001, '#355a86'), (1, '#132845')])
    glow(img, 300, 470, 45, '#ffd9a0', 1.0, core='#ffe8c4')
    im, d = draw(img)
    rng = np.random.default_rng(12)
    for bx, s in [(620, 1.0), (850, .8), (1010, .65)]:  # sailboats
        by = 520 + (1 - s) * 30
        d.polygon([(bx - 70 * s, by), (bx + 70 * s, by), (bx + 50 * s, by + 22 * s), (bx - 50 * s, by + 22 * s)], fill=(30, 30, 52))
        d.line([(bx, by), (bx, by - 170 * s)], fill=(30, 30, 52), width=3)
        d.polygon([(bx + 4, by - 160 * s), (bx + 4, by - 10 * s), (bx + 70 * s, by - 10 * s)], fill=(250, 236, 222))
        d.polygon([(bx - 4, by - 140 * s), (bx - 4, by - 10 * s), (bx - 50 * s, by - 10 * s)], fill=(240, 210, 196))
        for k in range(14):
            y = by + 26 * s + k * 7; d.line([(bx - 50 * s + rng.uniform(-8, 8), y), (bx + 50 * s + rng.uniform(-8, 8), y)], fill=(60, 70, 100), width=2)
    for k in range(200):
        y = 485 + k * 1.5; x = 300 + rng.normal(0, 14 + k * .2); w = rng.uniform(10, 70)
        d.line([(x - w / 2, y), (x + w / 2, y)], fill=(255, 200, 130), width=2)
    d.rectangle([0, 560, 180, 600], fill=(40, 34, 50))
    for x in range(10, 180, 34): d.rectangle([x, 560, x + 8, 640], fill=(40, 34, 50))
    save(np.array(im, float), 'harbor')

def library():  # a colourful little free library / bookshelf
    img = grad([(0, '#cfe3d4'), (1, '#9fc7b0')])
    im, d = draw(img)
    rng = np.random.default_rng(14)
    d.rectangle([150, 70, 1050, 760], fill=(110, 64, 44)); d.rectangle([180, 100, 1020, 730], fill=(64, 38, 28))
    cols = [(214, 96, 72), (240, 178, 82), (72, 132, 160), (96, 156, 112), (196, 120, 160), (236, 222, 196), (60, 84, 120), (176, 64, 64), (232, 140, 90), (120, 96, 160)]
    for shelf in range(4):
        top = 110 + shelf * 158; base = top + 140
        d.rectangle([180, base, 1020, base + 14], fill=(110, 64, 44))
        x = 196
        while x < 1000:
            w = rng.uniform(18, 40); h = rng.uniform(90, 136); col = cols[rng.integers(len(cols))]
            if x + w > 1004: break
            if rng.random() < .07 and x + 80 < 1000:  # a leaning book
                d.polygon([(x, base), (x + 24, base), (x + 74, base - h * .9), (x + 50, base - h * .9)], fill=col); x += 80; continue
            d.rectangle([x, base - h, x + w, base], fill=col)
            if rng.random() < .6: d.rectangle([x + 4, base - h + 14, x + w - 4, base - h + 20], fill=tuple(min(255, v + 50) for v in col))
            x += w + rng.uniform(1, 4)
    save(np.array(im, float), 'library')

def postcards():
    img = grad([(0, '#e9dcc8'), (1, '#dccab0')])
    im = Image.fromarray(img.astype('uint8')).convert('RGBA')
    rng = np.random.default_rng(16)
    pal = [('#e7704f', '#ffd28a'), ('#3d7ea6', '#a8d8e8'), ('#5c9e6e', '#f2e3a0'), ('#b6588c', '#f6c1c8'), ('#f0a33c', '#fff1c4'), ('#4a5899', '#f59e8b')]
    for k in range(13):
        a, b = pal[k % len(pal)]
        card = Image.new('RGBA', (320, 210), (250, 246, 238, 255)); cd = ImageDraw.Draw(card)
        g = grad([(0, a), (1, b)], h=170, w=280)
        card.paste(Image.fromarray(g.astype('uint8')), (20, 20))
        cd.ellipse([180, 40, 240, 100], fill=tuple(int(v) for v in c('#fff3d6')) + (255,))
        cd.polygon([(20, 190), (120, 110), (200, 190)], fill=tuple(int(v * .7) for v in c(a)) + (255,))
        cd.polygon([(120, 190), (230, 120), (300, 190)], fill=tuple(int(v * .55) for v in c(a)) + (255,))
        card = card.rotate(rng.uniform(-24, 24), expand=True, resample=Image.BICUBIC)
        sh = Image.new('RGBA', card.size, (0, 0, 0, 0)); sh.putalpha(card.split()[3].point(lambda v: int(v * .25)))
        x, y = int(rng.uniform(-60, W - 260)), int(rng.uniform(-60, H - 180))
        im.alpha_composite(sh.filter(ImageFilter.GaussianBlur(8)), (x + 8, y + 12)); im.alpha_composite(card, (x, y))
    save(np.array(im.convert('RGB'), float), 'postcards', blur=0.3)

def quilt():
    img = np.zeros((H, W, 3))
    im, d = draw(img)
    rng = np.random.default_rng(18)
    pal = [(214, 96, 72), (240, 178, 82), (72, 132, 160), (96, 156, 112), (236, 222, 196), (176, 64, 64), (120, 96, 160), (242, 204, 170), (60, 84, 120)]
    s = 100
    for gy in range(0, H, s):
        for gx in range(0, W, s):
            a, b = rng.choice(len(pal), 2, replace=False); a, b = pal[a], pal[b]
            d.rectangle([gx, gy, gx + s, gy + s], fill=a)
            kind = rng.integers(3)
            if kind == 0: d.polygon([(gx, gy), (gx + s, gy), (gx, gy + s)], fill=b)
            elif kind == 1: d.rectangle([gx + 25, gy + 25, gx + 75, gy + 75], fill=b)
            else: d.polygon([(gx + 50, gy), (gx + s, gy + 50), (gx + 50, gy + s), (gx, gy + 50)], fill=b)
            for t in range(0, s, 10):  # stitches
                d.line([(gx + t, gy + 3), (gx + t + 5, gy + 3)], fill=(255, 250, 240), width=1)
                d.line([(gx + 3, gy + t), (gx + 3, gy + t + 5)], fill=(255, 250, 240), width=1)
    img = np.array(im, float)
    shade = 1 - .28 * ((X - W * .7) ** 2 / W ** 2 + (Y - H * .3) ** 2 / H ** 2)  # soft light
    save(img * shade[..., None], 'quilt', blur=0.6)

def meetup():  # a small room, a projector screen, people's heads
    img = grad([(0, '#1d1a2e'), (1, '#2c2540')])
    im, d = draw(img)
    d.rectangle([300, 90, 900, 430], fill=(244, 240, 228))
    d.rectangle([350, 140, 850, 180], fill=(52, 120, 104)); d.rectangle([350, 210, 700, 226], fill=(120, 120, 130))
    d.rectangle([350, 246, 760, 262], fill=(150, 150, 160)); d.rectangle([350, 282, 640, 298], fill=(150, 150, 160))
    d.ellipse([720, 280, 820, 380], fill=(238, 170, 80))
    img = np.array(im, float)
    glow(img, 600, 260, 150, '#fff6e0', .55)
    beam = np.clip(1 - np.abs((X - 600) / (60 + (800 - Y) * .55)), 0, 1) * (Y > 300) * .12
    img = img + (255 - img) * beam[..., None]
    im, d = draw(img)
    rng = np.random.default_rng(20)
    for row, (y, r, col) in enumerate([(560, 46, (24, 20, 36)), (660, 58, (16, 14, 26)), (770, 72, (10, 9, 18))]):
        x = rng.uniform(-30, 40)
        while x < W + 60:
            d.ellipse([x - r, y - r * 1.15, x + r, y + r], fill=col); d.rectangle([x - r * 1.5, min(y + r * .7, H - 1), x + r * 1.5, H], fill=col)
            x += r * rng.uniform(2.6, 3.4)
    save(np.array(im, float), 'meetup')

def market():
    img = grad([(0, '#f3e6cf'), (1, '#e6d2b2')])
    im, d = draw(img)
    rng = np.random.default_rng(22)
    crates = [((200, 60, 50), 34), ((240, 160, 40), 30), ((120, 170, 70), 28), ((150, 40, 80), 22), ((246, 210, 80), 32), ((220, 100, 40), 36)]
    for k, (col, r) in enumerate(crates):
        cx, cy = 60 + (k % 3) * 380, 40 + (k // 3) * 380
        d.rectangle([cx, cy, cx + 340, cy + 340], fill=(160, 112, 70)); d.rectangle([cx + 14, cy + 14, cx + 326, cy + 326], fill=(120, 80, 50))
        pts = []
        for _ in range(400):
            x, y = rng.uniform(cx + 14 + r * .6, cx + 326 - r * .6), rng.uniform(cy + 14 + r * .6, cy + 326 - r * .6)
            if all((x - a) ** 2 + (y - b) ** 2 > (r * 1.7) ** 2 for a, b in pts): pts.append((x, y))
        for x, y in pts:
            rr = r * rng.uniform(.85, 1.05); shade = rng.uniform(.82, 1.05)
            d.ellipse([x - rr, y - rr, x + rr, y + rr], fill=tuple(int(min(255, v * shade)) for v in col))
            d.ellipse([x - rr * .55, y - rr * .6, x - rr * .15, y - rr * .25], fill=tuple(int(min(255, v * 1.3 + 30)) for v in col))
    save(np.array(im, float), 'market')

def balloons():
    img = grad([(0, '#8fc3e8'), (.6, '#d7ecf5'), (1, '#f5e9d6')])
    for k, (col, base, amp) in enumerate([('#a9c9a4', 560, 30), ('#7fae84', 630, 26), ('#5c8f68', 720, 20)]):
        fill_below(img, ridge(60 + k, base, amp, 110), col, 2)
    im = Image.fromarray(img.astype('uint8')); d = ImageDraw.Draw(im)
    rng = np.random.default_rng(24)
    pal = [((230, 90, 70), (250, 200, 80)), ((70, 120, 190), (240, 240, 240)), ((240, 160, 60), (200, 60, 80)), ((120, 80, 160), (250, 200, 120)), ((60, 150, 120), (250, 230, 160))]
    for k, (x, y, s) in enumerate([(300, 260, 1.0), (680, 170, .8), (920, 330, .65), (520, 420, .5), (1080, 150, .45)]):
        a, b = pal[k]; rw, rh = 80 * s, 96 * s
        for t in range(6):  # stripes
            x0 = x - rw + t * rw / 3
            d.chord([x - rw, y - rh, x + rw, y + rh], 0, 360, fill=a) if t == 0 else None
        for t in range(1, 6, 2):
            d.pieslice([x - rw * (1 - t / 6), y - rh, x + rw * (1 - t / 6), y + rh], 0, 360, fill=b if t % 4 == 1 else a)
        d.polygon([(x - rw * .55, y + rh * .8), (x + rw * .55, y + rh * .8), (x + rw * .2, y + rh * 1.25), (x - rw * .2, y + rh * 1.25)], fill=a)
        d.rectangle([x - 16 * s, y + rh * 1.35, x + 16 * s, y + rh * 1.55], fill=(120, 80, 50))
        d.line([(x - rw * .2, y + rh * 1.25), (x - 14 * s, y + rh * 1.35)], fill=(90, 70, 60), width=2)
        d.line([(x + rw * .2, y + rh * 1.25), (x + 14 * s, y + rh * 1.35)], fill=(90, 70, 60), width=2)
    save(np.array(im, float), 'balloons')

def notebook():  # weeknotes: an open notebook, a pen and a cup
    img = grad([(0, '#c98e62'), (1, '#a86f48')])
    im, d = draw(img)
    rng = np.random.default_rng(26)
    for _ in range(60):  # wood grain
        y = rng.uniform(0, H); d.line([(0, y), (W, y + rng.uniform(-30, 30))], fill=(150, 98, 64), width=2)
    d.rounded_rectangle([170, 130, 850, 700], 14, fill=(250, 246, 236)); d.line([(510, 130), (510, 700)], fill=(214, 206, 190), width=3)
    for y in range(190, 680, 30):
        d.line([(200, y), (490, y)], fill=(196, 214, 230), width=2); d.line([(530, y), (820, y)], fill=(196, 214, 230), width=2)
    for k, y in enumerate(range(186, 520, 30)):
        w = rng.uniform(120, 280); d.line([(210, y - 6), (210 + w, y - 6)], fill=(60, 70, 100), width=3)
        if k < 7: d.line([(540, y - 6), (540 + rng.uniform(100, 260), y - 6)], fill=(60, 70, 100), width=3)
    d.line([(600, 600), (840, 420)], fill=(40, 60, 90), width=14); d.line([(600, 600), (585, 612)], fill=(220, 190, 90), width=8)
    d.ellipse([890, 230, 1110, 450], fill=(240, 236, 228)); d.ellipse([915, 255, 1085, 425], fill=(96, 58, 36)); d.ellipse([950, 290, 1010, 330], fill=(140, 92, 60))
    d.ellipse([1080, 310, 1140, 370], outline=(240, 236, 228), width=14)
    save(np.array(im, float), 'notebook')

if __name__ == '__main__':
    for f in [mountains, sea, city, autumn, snow, fog, harbor, library, postcards, quilt, meetup, market, balloons, notebook]: f()

def sanfrancisco():  # photo of the day: the city and the bridge at golden hour (Dec 12: "something livelier")
    global W, H, Y, X
    W0, H0 = W, H; W, H = 1500, 1200; Y = np.arange(H)[:, None].astype(float); X = np.arange(W)[None, :].astype(float)
    hor = 760
    img = grad([(0, '#1d2a5e'), (.25, '#5a4c8e'), (.48, '#e9806a'), (.6, '#ffc06e'), (hor / H, '#ffe2a0'), (hor / H + .0001, '#3d5f8a'), (1, '#16304e')], h=H, w=W)
    glow(img, 1060, 640, 70, '#ffe6b0', 1.4, core='#fff3d4')
    # Marin hills behind, left
    hl = np.where(X[0] < 920, ridge(81, 600, 40, 140, w=W) + (X[0] / 920) ** 2.2 * 170, 2000)
    m = (np.clip((Y - hl[None, :]) / 2 + .5, 0, 1) * (Y <= hor))[..., None]
    img[:] = img * (1 - m) + c('#6b4a6e') * m
    im, d = draw(img); rng = np.random.default_rng(82)
    # the city, right of centre
    sky = []
    x = 820
    while x < W:
        w = rng.uniform(26, 60); h = rng.uniform(40, 190) * (1.2 if 1000 < x < 1300 else .8)
        sky.append((x, w, h)); x += w + rng.uniform(0, 4)
    for x, w, h in sky:
        d.rectangle([x, hor - h, x + w, hor], fill=(52, 44, 78))
        for wy in np.arange(hor - h + 8, hor - 6, 11):
            for wx in np.arange(x + 5, x + w - 6, 9):
                if rng.random() < .3: d.rectangle([wx, wy, wx + 4, wy + 5], fill=(255, 206, 120))
    # Transamerica pyramid and Salesforce tower
    d.polygon([(1150, hor), (1205, hor), (1177.5, hor - 330)], fill=(64, 54, 92)); d.rectangle([1170, hor - 360, 1185, hor - 300], fill=(64, 54, 92))
    d.rounded_rectangle([1260, hor - 360, 1320, hor + 5], 28, fill=(58, 50, 88))
    for wy in range(hor - 330, hor - 10, 14): d.line([(1266, wy), (1314, wy)], fill=(120, 96, 130), width=2)
    # Coit Tower on its hill
    d.pieslice([880, hor - 70, 1040, hor + 70], 180, 360, fill=(60, 52, 84)); d.rectangle([952, hor - 150, 968, hor - 50], fill=(230, 214, 200))
    # water: sun path
    for k in range(300):
        y = hor + 4 + k * 1.4; xx = 1060 + rng.normal(0, 16 + k * .3); w = rng.uniform(10, 90) * max(.25, 1 - k / 400)
        d.line([(xx - w / 2, y), (xx + w / 2, y)], fill=(255, 200, 120), width=2)
    for _ in range(160):
        y = rng.uniform(hor + 10, H); xx = rng.uniform(0, W); w = rng.uniform(20, 110)
        d.line([(xx, y), (xx + w, y)], fill=(80, 116, 160), width=2)
    # the Golden Gate Bridge, foreground left: two towers, deck, cables
    red = (196, 64, 40); deck = 820
    def tower(tx, top, s):
        d.rectangle([tx - 22 * s, top, tx - 10 * s, deck + 120], fill=red); d.rectangle([tx + 10 * s, top, tx + 22 * s, deck + 120], fill=red)
        for f in (0.05, .35, .6, .82): d.rectangle([tx - 22 * s, top + (deck - top) * f, tx + 22 * s, top + (deck - top) * f + 10 * s], fill=red)
    t1, t2 = 170, 690; top1, top2 = 300, 420
    tower(t1, top1, 1.0); tower(t2, top2, .8)
    def cable(xa, ya, xb, yb, sag):
        pts = [(xa + (xb - xa) * t, ya + (yb - ya) * t + sag * 4 * t * (1 - t)) for t in np.linspace(0, 1, 60)]
        d.line(pts, fill=red, width=5)
        for k in range(1, 59, 2):
            px, py = pts[k]; dy = deck - 4
            if py < dy: d.line([(px, py), (px, dy)], fill=(176, 58, 38), width=1)
    cable(t1, top1 + 6, t2, top2 + 6, 330); cable(-200, deck - 10, t1, top1 + 6, -60); cable(t2, top2 + 6, 820, deck - 6, -30)
    d.polygon([(-10, deck - 6), (840, deck - 14), (840, deck), (-10, deck + 14)], fill=(150, 46, 30))
    img = np.array(im, float)
    # a low fog bank rolling in under the bridge
    fogm = (0.55 * np.exp(-((Y - 790) / 40) ** 2) * np.clip((780 - X) / 500, 0, 1))[..., None]
    img = img * (1 - fogm) + c('#fbe6dc') * fogm
    save(img, 'sanfrancisco')
    W, H = W0, H0; Y = np.arange(H)[:, None].astype(float); X = np.arange(W)[None, :].astype(float)
