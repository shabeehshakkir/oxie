#!/usr/bin/env python3
"""Generate a clean minimalist Oxie.icns app icon using stdlib PNG + macOS iconutil."""

import math
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib


def write_png(path: str, size: int, rgba: bytearray) -> None:
    def chunk(tag: bytes, data: bytes) -> bytes:
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)

    raw = bytearray()
    stride = size * 4
    for y in range(size):
        raw.append(0)
        raw.extend(rgba[y * stride : (y + 1) * stride])

    ihdr = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    data = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(bytes(raw), 6)) + chunk(b"IEND", b"")
    with open(path, "wb") as f:
        f.write(data)


def sd_rounded_box(px: float, py: float, hx: float, hy: float, r: float) -> float:
    qx = abs(px) - hx + r
    qy = abs(py) - hy + r
    return min(max(qx, qy), 0.0) + math.hypot(max(qx, 0.0), max(qy, 0.0)) - r


def clamp01(v: float) -> float:
    return 0.0 if v < 0.0 else (1.0 if v > 1.0 else v)


def smoothstep(e0: float, e1: float, x: float) -> float:
    t = clamp01((x - e0) / (e1 - e0))
    return t * t * (3.0 - 2.0 * t)


def render_icon(size: int) -> bytearray:
    buf = bytearray(size * size * 4)
    inv = 1.0 / size
    aa = 1.5 * inv

    for y in range(size):
        ny = (y + 0.5) * inv
        for x in range(size):
            nx = (x + 0.5) * inv
            cx, cy = nx - 0.5, ny - 0.5

            # Outer macOS rounded-square badge.
            badge_d = sd_rounded_box(cx, cy, 0.42, 0.42, 0.185)
            badge_a = 1.0 - smoothstep(-aa, aa, badge_d)
            if badge_a <= 0.0:
                continue

            # Subtle dark slate vertical gradient.
            bg_r = 0.11 + 0.05 * (1.0 - ny)
            bg_g = 0.13 + 0.05 * (1.0 - ny)
            bg_b = 0.18 + 0.06 * (1.0 - ny)

            r, g, b = bg_r, bg_g, bg_b

            # Inner crisp white document sheet.
            doc_d = sd_rounded_box(cx, cy + 0.005, 0.225, 0.285, 0.04)
            # Soft shadow under document sheet.
            sh_d = sd_rounded_box(cx, cy - 0.015, 0.225, 0.285, 0.04)
            sh_a = (1.0 - smoothstep(-0.01, 0.06, sh_d)) * 0.35
            r *= 1.0 - sh_a
            g *= 1.0 - sh_a
            b *= 1.0 - sh_a

            # Clip top-right fold corner.
            fold_cut = (nx - 0.59) + (0.34 - ny)
            doc_a = 1.0 - smoothstep(-aa, aa, doc_d)
            if doc_a > 0.0 and fold_cut < 0.0:
                # Warm off-white paper.
                pr, pg, pb = 0.96, 0.96, 0.97
                # Three subtle text lines + coral accent bar.
                if 0.33 < nx < 0.58 and 0.36 < ny < 0.405:
                    pr, pg, pb = 0.93, 0.38, 0.22
                elif 0.33 < nx < 0.66 and 0.47 < ny < 0.50:
                    pr, pg, pb = 0.72, 0.75, 0.80
                elif 0.33 < nx < 0.63 and 0.545 < ny < 0.575:
                    pr, pg, pb = 0.78, 0.80, 0.84
                elif 0.33 < nx < 0.54 and 0.62 < ny < 0.65:
                    pr, pg, pb = 0.78, 0.80, 0.84
                r = r * (1.0 - doc_a) + pr * doc_a
                g = g * (1.0 - doc_a) + pg * doc_a
                b = b * (1.0 - doc_a) + pb * doc_a
            elif doc_a > 0.0 and fold_cut >= 0.0 and fold_cut <= 0.13:
                # Folded corner flap.
                fold_d = max(nx - 0.725, 0.21 - ny)
                if fold_d <= 0.0 and (nx - 0.59) < 0.135 and (0.34 - ny) < 0.135:
                    r = r * (1.0 - doc_a) + 0.82 * doc_a
                    g = g * (1.0 - doc_a) + 0.84 * doc_a
                    b = b * (1.0 - doc_a) + 0.88 * doc_a

            idx = (y * size + x) * 4
            buf[idx] = int(clamp01(r) * 255.0 + 0.5)
            buf[idx + 1] = int(clamp01(g) * 255.0 + 0.5)
            buf[idx + 2] = int(clamp01(b) * 255.0 + 0.5)
            buf[idx + 3] = int(clamp01(badge_a) * 255.0 + 0.5)
    return buf


def main() -> None:
    if len(sys.argv) not in (2, 3):
        print(f"Usage: {sys.argv[0]} <output.icns> [master.png]", file=sys.stderr)
        sys.exit(1)
    out_icns = sys.argv[1]
    script_dir = os.path.dirname(os.path.abspath(__file__))
    default_master = os.path.normpath(
        os.path.join(script_dir, "..", "crates", "oxie-macos", "resources", "OxieIcon.png")
    )
    master_png = sys.argv[2] if len(sys.argv) == 3 else default_master

    tmp = tempfile.mkdtemp(prefix="oxie-icon-")
    try:
        iconset = os.path.join(tmp, "Oxie.iconset")
        os.makedirs(iconset, exist_ok=True)
        if os.path.isfile(master_png):
            base_png = master_png
        else:
            # Procedural fallback when OxieIcon.png is not present.
            base_png = os.path.join(tmp, "base_512.png")
            write_png(base_png, 512, render_icon(512))
        targets = [
            ("icon_16x16.png", 16),
            ("icon_16x16@2x.png", 32),
            ("icon_32x32.png", 32),
            ("icon_32x32@2x.png", 64),
            ("icon_128x128.png", 128),
            ("icon_128x128@2x.png", 256),
            ("icon_256x256.png", 256),
            ("icon_256x256@2x.png", 512),
            ("icon_512x512.png", 512),
            ("icon_512x512@2x.png", 1024),
        ]
        for name, px in targets:
            dest = os.path.join(iconset, name)
            subprocess.run(
                ["sips", "-z", str(px), str(px), base_png, "--out", dest],
                check=True,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
        subprocess.run(["iconutil", "-c", "icns", iconset, "-o", out_icns], check=True)
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    main()
