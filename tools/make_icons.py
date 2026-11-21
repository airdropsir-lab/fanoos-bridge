"""Generates placeholder app icons (navy + amber, Fanoos colours) for Windows and Android."""
import os, sys
from PIL import Image, ImageDraw

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
NAVY, AMBER, LIGHT = (16, 27, 51, 255), (245, 166, 35, 255), (255, 214, 140, 255)

def draw(size):
    s = size / 1024
    im = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    d = ImageDraw.Draw(im)
    d.rounded_rectangle([0, 0, size - 1, size - 1], radius=int(220 * s), fill=NAVY)
    # monitor
    d.rounded_rectangle([150*s, 250*s, 690*s, 610*s], radius=int(40*s), outline=AMBER, width=max(2, int(46*s)))
    d.rectangle([370*s, 610*s, 470*s, 700*s], fill=AMBER)
    d.rounded_rectangle([290*s, 690*s, 550*s, 740*s], radius=int(20*s), fill=AMBER)
    # phone in front
    d.rounded_rectangle([600*s, 380*s, 860*s, 830*s], radius=int(50*s), fill=NAVY, outline=LIGHT, width=max(2, int(40*s)))
    d.ellipse([705*s, 755*s, 755*s, 805*s], fill=LIGHT)
    # link arc
    d.arc([440*s, 120*s, 900*s, 520*s], start=200, end=330, fill=LIGHT, width=max(2, int(30*s)))
    return im

win = os.path.join(ROOT, "windows", "src-tauri", "icons")
os.makedirs(win, exist_ok=True)
base = draw(1024)
base.save(os.path.join(win, "app-icon.png"))
for name, px in [("32x32.png", 32), ("128x128.png", 128), ("128x128@2x.png", 256), ("icon.png", 512)]:
    draw(px).save(os.path.join(win, name))
draw(256).save(os.path.join(win, "icon.ico"), sizes=[(16,16),(24,24),(32,32),(48,48),(64,64),(128,128),(256,256)])

res = os.path.join(ROOT, "android", "app", "src", "main", "res")
for q, px in [("mdpi", 48), ("hdpi", 72), ("xhdpi", 96), ("xxhdpi", 144), ("xxxhdpi", 192)]:
    p = os.path.join(res, f"mipmap-{q}")
    os.makedirs(p, exist_ok=True)
    draw(px).save(os.path.join(p, "ic_launcher.png"))
print("icons written")
