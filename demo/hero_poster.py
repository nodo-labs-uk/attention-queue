#!/usr/bin/env python3
"""Makes docs/media/hero-poster.svg: one frame of docs/media/hero.svg, still,
with a play button over it. The README shows it and links it to the
animation, so the demo plays only when asked; a README cannot pause an
animation or run a player.

Usage: hero_poster.py [frame] [out]. The frame is counted from 0."""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
HERO = ROOT / "docs" / "media" / "hero.svg"
FRAME = int(sys.argv[1]) if len(sys.argv) > 1 else 20
OUT = pathlib.Path(sys.argv[2]) if len(sys.argv) > 2 else ROOT / "docs" / "media" / "hero-poster.svg"


def main():
    svg = HERO.read_text()
    width, height = (int(v) for v in re.search(r'width="(\d+)" height="(\d+)"', svg).groups())
    # The frames sit one under another in the film, each `height` lower.
    start = svg.index('<g class="film">') + len('<g class="film">')
    end = svg.rindex("</g>")
    frames = re.findall(r'<g(?: transform="translate\(0 \d+\)")?>.*?</g>', svg[start:end], re.S)
    frame = re.sub(r'^<g transform="translate\(0 \d+\)">', "<g>", frames[FRAME])
    cx, cy = width / 2, height / 2 - 40
    button = (
        f'<rect width="{width}" height="{height}" fill="#1d1f21" opacity="0.55"/>'
        f'<circle cx="{cx}" cy="{cy}" r="52" fill="#f0c674"/>'
        f'<path d="M{cx - 16} {cy - 26} L{cx + 28} {cy} L{cx - 16} {cy + 26} Z" fill="#282c34"/>'
        f'<rect x="{cx - 200}" y="{cy + 70}" width="400" height="44" rx="10" fill="#1d1f21" opacity="0.9"/>'
        f'<text class="cap" x="{cx}" y="{cy + 100}">Watch aq at work: one minute</text>'
    )
    head = re.sub(r"\.film\{animation:[^}]*\}", "", svg[:svg.index('<g class="film">')])
    head = re.sub(r"@keyframes play\{.*?\}\}", "", head, flags=re.S)
    # hero.svg holds one svg inside another: close as many as it opens.
    close = "</svg>\n" * head.count("<svg")
    OUT.write_text(f"{head}{frame}{button}\n{close}")
    print(f"{OUT}: frame {FRAME} of {len(frames)}, {OUT.stat().st_size // 1024} KB")


if __name__ == "__main__":
    main()
