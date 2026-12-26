#!/usr/bin/env python3
"""Make the Access pictures of TAC from docs/brand/access-card.webp, the picture in Access's card on the HackNyang home page.

usage: python tools/brand_crop.py        needs Pillow (only to remake the pictures, not to build or run TAC)

  sizes of 64 px and up     the whole card: the picture in a cyan ring, transparent outside
  sizes of 48 px and down   the same picture closer to the face, so that the head is still a head at 16 px
The ring has the measures of the home page (css/site.css, .ring). Where the picture comes from: docs/brand/PROVENANCE.md.
"""
import io
import struct
from pathlib import Path

from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parent.parent
RING, INK = "#17cfe0", "#3b2519"        # --c of .c-access and --ink of the home page
FACE = (48, 0, 258, 210)                # the whole head with both ears, centred, inside a circle; inside the 300 px source
BIG = 1408                              # work size: every picture below is a downscale of it
SMALL = 48                              # up to this size the face, above it the card


def disc(margin):
    m = Image.new("L", (BIG, BIG), 0)
    ImageDraw.Draw(m).ellipse((margin, margin, BIG - 1 - margin, BIG - 1 - margin), fill=255)
    return m


def card(picture, ink=2.5 / 124, ring=.045):
    """The picture in a ring; ink and ring are widths as a share of the whole."""
    ink, edge = BIG * ink, BIG * (ink + ring)
    side = round(BIG - 2 * edge)
    c = Image.new("RGBA", (BIG, BIG), RING)
    c.paste(picture.resize((side, side), Image.LANCZOS), (round(edge), round(edge)), disc(edge).crop((round(edge), round(edge), round(edge) + side, round(edge) + side)))
    out = Image.new("RGBA", (BIG, BIG), INK)
    out.paste(c, (0, 0), disc(ink))
    out.putalpha(disc(0))
    return out


def png(image):
    b = io.BytesIO()
    image.save(b, "PNG", optimize=True)
    return b.getvalue()


def ico(path, frames):
    """An .ico with one PNG per size, in the order given (Tauri takes the first one for the window)."""
    head = struct.pack("<HHH", 0, 1, len(frames))
    at = len(head) + 16 * len(frames)
    table, data = b"", b""
    for size, image in frames:
        blob = png(image)
        table += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(blob), at + len(data))
        data += blob
    path.write_bytes(head + table + data)


def icns(path, frames):
    body = b"".join(kind.encode() + struct.pack(">I", 8 + len(blob)) + blob for kind, blob in ((k, png(i)) for k, i in frames))
    path.write_bytes(b"icns" + struct.pack(">I", 8 + len(body)) + body)


def main() -> None:
    picture = Image.open(ROOT / "docs/brand/access-card.webp").convert("RGB")
    assert picture.size == (300, 300) and min(FACE) >= 0 and max(FACE) <= 300, "the face box must stay inside the source"
    whole, face = card(picture), card(picture.crop(FACE), ink=0, ring=.06)

    def at(size):
        return (face if size <= SMALL else whole).resize((size, size), Image.LANCZOS)

    icons = ROOT / "src-tauri/icons"
    pngs = {icons / "32x32.png": 32, icons / "64x64.png": 64, icons / "128x128.png": 128, icons / "128x128@2x.png": 256,
            icons / "icon.png": 512, icons / "StoreLogo.png": 50,
            **{icons / f"Square{n}x{n}Logo.png": n for n in (30, 44, 71, 89, 107, 142, 150, 284, 310)},
            ROOT / "assets/app-icon.png": 1024, ROOT / "assets/mascot.png": 352,
            ROOT / "public/mascot.png": 168}
    for path, size in pngs.items():
        at(size).save(path, optimize=True)
        print(path.relative_to(ROOT).as_posix(), size)
    # quick start shows the head at 34 px (102 px at 3x): the face, whatever the file size
    face.resize((102, 102), Image.LANCZOS).save(ROOT / "public/mascot-face.png", optimize=True)
    print("public/mascot-face.png", 102)

    ico(icons / "icon.ico", [(n, at(n)) for n in (32, 16, 24, 48, 64, 256)])
    icns(icons / "icon.icns", [(k, at(n)) for k, n in (("icp4", 16), ("icp5", 32), ("ic11", 32), ("ic12", 64), ("ic07", 128),
                                                      ("ic13", 256), ("ic08", 256), ("ic14", 512), ("ic09", 512), ("ic10", 1024))])
    print("src-tauri/icons/icon.ico, icon.icns")


if __name__ == "__main__":
    main()
