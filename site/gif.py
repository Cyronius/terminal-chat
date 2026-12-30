# Draws the GIF and its still picture from the screens of a recorded session, 2026-12-28. gif.py <screens.json> <font.ttf> <out folder>
import json, sys
from PIL import Image, ImageDraw, ImageFont
d = json.load(open(sys.argv[1], encoding="utf-8")); out = sys.argv[3]
SIZE, LINE, PAD, STEP, WAIT, LAST, SPEED, GAP = 24, 34, 28, .08, 0, 4.0, 1.3, .04
BG, FG = (8, 11, 15), (222, 226, 231)
BASE = ["15191e", "e8605b", "7ccd8e", "d9b25f", "6ea8e6", "c08be0", "5fc7cf", "dee2e7", "82878e", "fb9890", "9be0aa", "ecca84", "93c0f0", "d5aaf0", "8adce2", "ffffff"]

def font(weight):
    f = ImageFont.truetype(sys.argv[2], SIZE)
    try: f.set_variation_by_axes([weight])
    except OSError: pass
    return f
NORMAL, BOLD = font(400), font(700)
CELL = NORMAL.getlength("M")

def rgb(c, default):
    if c is None: return default
    if isinstance(c, list): return tuple(c)
    if c < 16: return tuple(bytes.fromhex(BASE[c]))
    if c > 231: return (8 + 10 * (c - 232),) * 3
    c -= 16
    return tuple(0 if x == 0 else 55 + 40 * x for x in (c // 36, c // 6 % 6, c % 6))

def draw(s):
    im = Image.new("RGB", (round(d["cols"] * CELL) + 2 * PAD, d["rows"] * LINE + 2 * PAD), BG); g = ImageDraw.Draw(im)
    at = lambda r, c: (PAD + c * CELL, PAD + r * LINE)
    for r, c, text, fg, bg, bold, dim in s["cells"]:
        x, y = at(r, c)
        if bg is not None: g.rectangle((round(x), y, round(x + CELL) - 1, y + LINE - 1), fill=rgb(bg, BG))
        color = rgb(fg, FG)
        if dim: color = tuple((a * 6 + b * 4) // 10 for a, b in zip(color, BG))
        g.text((x, y + 2), text, font=BOLD if bold else NORMAL, fill=color)
    if s["cursor"]:
        x, y = at(*s["cursor"]); g.rectangle((round(x), y + 3, round(x + CELL) - 1, y + LINE - 4), fill=rgb(8, FG))
    return im

# The spinner shows for WAIT seconds, so 0 hides it, and the words of an answer come at most GAP seconds apart.
waits = lambda s: any(c[4] is not None for c in s["cells"])
screens, marks = d["screens"], d["marks"]
start, end, now, waited, answers, shown = marks[1][0], marks[-1][0], 0.0, 0.0, False, []
for a, b in zip(screens, screens[1:] + [{"t": end}]):
    if a["t"] < start:
        shown = [(0.0, a)]; continue
    time = (b["t"] - a["t"]) / SPEED
    # The next key or step ends the answer, so the pause before it stays.
    pause = any(a["t"] < m[0] <= b["t"] for m in marks)
    if waits(a):
        answers = True; time = min(time, max(0, WAIT - waited)); waited += time
        if time == 0: continue
    else:
        waited = 0.0
        if answers and not pause: time = min(time, GAP)
        if pause: answers = False
    shown.append((now, a)); now += time

frames, times, i, last = [], [], 0, None
for n in range(int(now / STEP) + 1):
    while i + 1 < len(shown) and shown[i + 1][0] <= n * STEP: i += 1
    key = json.dumps([shown[i][1]["cells"], shown[i][1]["cursor"]])
    if key == last: times[-1] += 80
    else: frames.append(draw(shown[i][1])); times.append(80); last = key
times[-1] += int(LAST * 1000)

# One palette for all frames, so that the colors do not flicker.
some = frames[::max(1, len(frames) // 12)] + [frames[-1]]
sheet = Image.new("RGB", (some[0].width, some[0].height * len(some)))
for k, f in enumerate(some): sheet.paste(f, (0, k * f.height))
palette = sheet.quantize(64, method=Image.Quantize.MEDIANCUT, dither=Image.Dither.NONE)
flat = [f.quantize(palette=palette, dither=Image.Dither.NONE) for f in frames]
flat[0].save(f"{out}/demo.gif", save_all=True, append_images=flat[1:], duration=times, loop=0, optimize=False, disposal=1)
frames[-1].save(f"{out}/demo.png", optimize=True)
print(len(frames), "frames", round(sum(times) / 1000, 1), "seconds", frames[0].size)
