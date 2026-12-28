"""Draws nexora.ico: a wing made of three swept feathers, white on black, with a Santa hat for the winter.
python icon/make_icon.py [--plain] [preview.png]     --plain leaves the hat off"""
import sys
from pathlib import Path
from PIL import Image, ImageDraw
S = 1024
hat = "--plain" not in sys.argv
im = Image.new("RGBA", (S, S))
d = ImageDraw.Draw(im)
top = 150 if hat else 32
d.rounded_rectangle((32 + (top - 32) // 2, top, S - 32 - (top - 32) // 2, S - 32), 200, fill="#191919")
wing = Image.new("RGBA", (S, S))
w = ImageDraw.Draw(wing)
for i, c in enumerate(("#c4c4c4", "#e0e0e0", "#ffffff")):
    y = 270 + i * 175
    x = 190 + i * 95
    w.polygon([(x, y), (840, y - 60), (700 - i * 40, y + 95), (x + 130, y + 110)], fill=c)
if hat:
    n = int(S * .82)
    im.alpha_composite(wing.resize((n, n), 1), ((S - n) // 2, 215))
    h = Image.new("RGBA", (S, S))
    k = ImageDraw.Draw(h)
    # the tip hangs over to the right
    k.polygon([(190, 400), (250, 250), (340, 130), (450, 70), (570, 80), (690, 150), (770, 270), (700, 262), (660, 290), (690, 400)], fill="#d9202c")
    k.polygon([(560, 215), (640, 200), (700, 262), (660, 290), (690, 400), (600, 400)], fill="#b01822")
    k.rounded_rectangle((140, 350, 740, 475), 62, fill="#ffffff")
    k.ellipse((690, 240, 850, 400), fill="#ffffff")
    h = h.rotate(14, 3, center=(440, 400)).resize((int(S * .8),) * 2, 1)
    im.alpha_composite(h, (0, 0))
else:
    im.alpha_composite(wing)
im.save(Path(__file__).with_name("nexora.ico"), sizes=[(s, s) for s in (16, 20, 24, 32, 48, 64, 256)])
for f in [a for a in sys.argv[1:] if a.endswith(".png")]:
    p = Image.new("RGB", (420, 256), "#3a3a3a")
    for s, x in ((256, 0), (64, 262), (32, 335), (24, 372), (16, 400)):
        t = im.resize((s, s), 1); p.paste(t, (x, 0), t)
    p.save(f)
im.resize((256, 256), 1).save(Path(__file__).with_name("nexora.png"))
