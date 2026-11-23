#!/usr/bin/env python3
"""Draws the source images the README screenshots annotate.

Everything on them is made up, so the screenshots show no real data.

    python3 docs/screenshots/demo-source.py DIR

writes DIR/demo.png (a fictional app, annotated by demo.blitz) and
DIR/bubbles.png (a plain backdrop with targets, for bubbles.blitz). Then:

    cp docs/screenshots/*.blitz DIR/
    blitzer edit DIR/demo.blitz --export docs/screenshots/annotated.png
    blitzer edit DIR/bubbles.blitz --export docs/screenshots/bubbles.png

editor.png is the editor window open on DIR/demo.blitz, Text bubble tool
active, resized to 1960x1100 so the canvas shows around the image, captured
with grim as DIR/editor-window.png and framed by editor-frame.blitz:

    blitzer edit DIR/editor-frame.blitz --export docs/screenshots/editor.png
"""
import random
import sys

from PIL import Image, ImageDraw, ImageFont

W, H = 1280, 760
BG, PANEL, CARD, LINE = (24, 25, 38), (30, 32, 48), (39, 41, 61), (58, 61, 86)
FG, DIM, ACCENT = (220, 224, 240), (138, 143, 172), (122, 162, 247)
GREEN, RED, YELLOW = (158, 206, 106), (247, 118, 142), (224, 175, 104)


def font(size, bold=False):
    name = "DejaVuSans-Bold.ttf" if bold else "DejaVuSans.ttf"
    for d in ("/usr/share/fonts/TTF/", "/usr/share/fonts/truetype/dejavu/", "/usr/share/fonts/dejavu-sans-fonts/"):
        try:
            return ImageFont.truetype(d + name, size)
        except OSError:
            pass
    return ImageFont.load_default()


def bubbles(out):
    w, h = 1200, 520
    img = Image.new("RGB", (w, h))
    d = ImageDraw.Draw(img)
    for y in range(h):
        t = y / h
        d.line((0, y, w, y), fill=(int(36 + 18 * t), int(40 + 14 * t), int(62 + 28 * t)))
    # The dots the six bubbles in bubbles.blitz point at.
    for i in range(6):
        x, y = 110 + (i % 3) * 400, 230 + (i // 3) * 250
        d.ellipse((x - 7, y - 7, x + 7, y + 7), fill=RED)
    img.save(out)


def main(out):
    img = Image.new("RGB", (W, H), BG)
    d = ImageDraw.Draw(img)
    rr = d.rounded_rectangle

    # Title bar.
    d.rectangle((0, 0, W, 44), fill=PANEL)
    for i, c in enumerate((RED, YELLOW, GREEN)):
        d.ellipse((18 + i * 22, 15, 32 + i * 22, 29), fill=c)
    d.text((W // 2, 22), "Lumen — Deployments", font=font(15, True), fill=FG, anchor="mm")

    # Sidebar.
    d.rectangle((0, 44, 220, H), fill=PANEL)
    d.text((24, 70), "◆ lumen", font=font(20, True), fill=ACCENT)
    items = ["Overview", "Deployments", "Services", "Logs", "Alerts", "Settings"]
    for i, name in enumerate(items):
        y = 120 + i * 44
        if name == "Deployments":
            rr((12, y - 8, 208, y + 26), 8, fill=CARD)
            d.rectangle((12, y - 8, 15, y + 26), fill=ACCENT)
        d.text((32, y), name, font=font(15, name == "Deployments"), fill=FG if name == "Deployments" else DIM)

    # Header.
    d.text((252, 70), "Deployments", font=font(26, True), fill=FG)
    d.text((252, 106), "production · eu-central", font=font(14), fill=DIM)
    rr((1098, 66, 1252, 102), 8, fill=ACCENT)
    d.text((1175, 84), "Deploy now", font=font(15, True), fill=BG, anchor="mm")

    # Stat cards.
    stats = [("Success rate", "99.2 %", GREEN), ("Median build", "3m 41s", FG), ("Failed today", "2", RED)]
    for i, (label, value, color) in enumerate(stats):
        x = 252 + i * 336
        rr((x, 140, x + 316, 236), 12, fill=CARD)
        d.text((x + 20, 158), label, font=font(14), fill=DIM)
        d.text((x + 20, 184), value, font=font(30, True), fill=color)

    # Chart.
    rr((252, 256, 820, 520), 12, fill=CARD)
    d.text((272, 274), "Build time, last 30 days", font=font(15, True), fill=FG)
    random.seed(7)
    vals = [3.2 + random.uniform(-0.6, 0.6) for _ in range(30)]
    vals[21] = 6.4  # the spike the annotations point at
    x0, y0, cw, ch = 286, 488, 510, 170
    for g in range(4):
        y = y0 - g * ch / 3
        d.line((x0, y, x0 + cw, y), fill=LINE, width=1)
        d.text((x0 - 10, y), f"{g * 2.5:.0f}m", font=font(11), fill=DIM, anchor="rm")
    pts = [(x0 + i * cw / 29, y0 - v / 7.5 * ch) for i, v in enumerate(vals)]
    d.line(pts, fill=ACCENT, width=3, joint="curve")
    for i, p in enumerate(pts):
        c = RED if i == 21 else ACCENT
        d.ellipse((p[0] - 4, p[1] - 4, p[0] + 4, p[1] + 4), fill=c)

    # Recent deployments.
    rr((840, 256, 1252, 520), 12, fill=CARD)
    d.text((860, 274), "Recent", font=font(15, True), fill=FG)
    rows = [("#4182", "api-gateway", "passed", GREEN), ("#4181", "billing", "failed", RED), ("#4180", "search", "passed", GREEN), ("#4179", "web", "passed", GREEN), ("#4178", "billing", "passed", GREEN)]
    for i, (num, svc, state, c) in enumerate(rows):
        y = 312 + i * 40
        d.text((860, y), num, font=font(14), fill=DIM)
        d.text((924, y), svc, font=font(14), fill=FG)
        rr((1160, y - 3, 1232, y + 19), 10, fill=c)
        d.text((1196, y + 8), state, font=font(12, True), fill=BG, anchor="mm")

    # Settings with a secret.
    rr((252, 540, 1252, 732), 12, fill=CARD)
    d.text((272, 558), "Pipeline settings", font=font(15, True), fill=FG)
    fields = [("Repository", "git@example.com:lumen/platform.git"), ("Deploy token", "lmn_live_8f3K29xQvB7mZp4TcW1sLd6R"), ("Notify", "#deployments")]
    for i, (k, v) in enumerate(fields):
        y = 598 + i * 42
        d.text((272, y + 6), k, font=font(14), fill=DIM)
        rr((420, y, 1232, y + 32), 6, fill=BG, outline=LINE)
        d.text((434, y + 7), v, font=font(14), fill=FG)

    img.save(out)


if __name__ == "__main__":
    out = sys.argv[1] if len(sys.argv) > 1 else "."
    main(f"{out}/demo.png")
    bubbles(f"{out}/bubbles.png")
