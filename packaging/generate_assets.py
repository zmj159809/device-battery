#!/usr/bin/env python3
"""Generate multi-size Windows app.ico and MSIX PNG assets using pure Python stdlib."""

from __future__ import annotations

import math
import os
import struct
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def clamp(v: float, lo: float = 0.0, hi: float = 1.0) -> float:
    return lo if v < lo else (hi if v > hi else v)


def lerp(a: float, b: float, t: float) -> float:
    return a + (b - a) * t


def blend(dst: list[float], r: float, g: float, b: float, a: float) -> None:
    sa = clamp(a)
    if sa <= 0.0:
        return
    dr, dg, db, da = dst
    out_a = sa + da * (1.0 - sa)
    if out_a <= 0.0:
        dst[0] = dst[1] = dst[2] = dst[3] = 0.0
        return
    dst[0] = (r * sa + dr * da * (1.0 - sa)) / out_a
    dst[1] = (g * sa + dg * da * (1.0 - sa)) / out_a
    dst[2] = (b * sa + db * da * (1.0 - sa)) / out_a
    dst[3] = out_a


def sd_round_box(px: float, py: float, cx: float, cy: float, hw: float, hh: float, r: float) -> float:
    dx = abs(px - cx) - (hw - r)
    dy = abs(py - cy) - (hh - r)
    return math.hypot(max(dx, 0.0), max(dy, 0.0)) + min(max(dx, dy), 0.0) - r


def point_in_poly(px: float, py: float, poly: list[tuple[float, float]]) -> bool:
    inside = False
    n = len(poly)
    for i in range(n):
        x1, y1 = poly[i]
        x2, y2 = poly[(i + 1) % n]
        if (y1 > py) != (y2 > py):
            x_int = (x2 - x1) * (py - y1) / (y2 - y1) + x1
            if px < x_int:
                inside = not inside
    return inside


def render_icon_rgba(width: int, height: int, opaque_bg: bool = False) -> bytes:
    """Render sleek wireless-battery icon centered inside width x height."""
    s = min(width, height)
    ox = (width - s) * 0.5
    oy = (height - s) * 0.5
    aa = 1.25 / max(s, 1)

    bolt_norm = [
        (0.505, 0.305),
        (0.395, 0.515),
        (0.478, 0.515),
        (0.430, 0.695),
        (0.590, 0.465),
        (0.505, 0.465),
    ]

    buf = bytearray(width * height * 4)
    for y in range(height):
        for x in range(width):
            px = [0.0, 0.0, 0.0, 0.0]
            if opaque_bg:
                vt = y / max(height - 1, 1)
                px = [
                    lerp(15, 24, vt),
                    lerp(23, 36, vt),
                    lerp(42, 58, vt),
                    1.0,
                ]

            u = (x + 0.5 - ox) / s
            v = (y + 0.5 - oy) / s

            # Outer rounded badge (slightly inset when drawn on opaque MSIX tile).
            pad = 0.14 if opaque_bg else 0.03
            half = 0.5 - pad
            radius = 0.22 * (half / 0.47)
            d_badge = sd_round_box(u, v, 0.5, 0.5, half, half, radius)
            a_badge = clamp(0.5 - d_badge / aa)
            if a_badge > 0.0:
                vt = clamp((v - pad) / max(1.0 - 2.0 * pad, 1e-4))
                br = lerp(30, 15, vt)
                bg = lerp(41, 23, vt)
                bb = lerp(59, 42, vt)
                blend(px, br, bg, bb, a_badge)
                # Subtle emerald-tinted rim.
                rim_w = max(0.022, 1.0 / max(s, 1))
                rim_a = clamp(1.0 - abs(d_badge + rim_w * 0.5) / (rim_w * 0.65)) * a_badge
                if rim_a > 0.0:
                    blend(px, 56, 189, 248, rim_a * 0.24)

            # Scale battery geometry smoothly relative to badge size.
            scale = (half / 0.47)
            bu = 0.5 + (u - 0.5) / scale
            bv = 0.5 + (v - 0.5) / scale

            # Battery body outline
            d_body = sd_round_box(bu, bv, 0.475, 0.50, 0.285, 0.185, 0.055)
            stroke = max(0.042, 1.2 / max(s, 1))
            a_outline = clamp(0.5 - (abs(d_body) - stroke * 0.5) / aa)
            if a_outline > 0.0:
                blend(px, 226, 232, 240, a_outline * 0.96)

            # Positive cap on the right
            d_cap = sd_round_box(bu, bv, 0.805, 0.50, 0.032, 0.080, 0.020)
            a_cap = clamp(0.5 - d_cap / aa)
            if a_cap > 0.0:
                blend(px, 226, 232, 240, a_cap * 0.96)

            # Inner battery fill (~78% charged green->emerald gradient)
            d_inner = sd_round_box(bu, bv, 0.475, 0.50, 0.228, 0.128, 0.026)
            a_inner = clamp(0.5 - d_inner / aa)
            if a_inner > 0.0 and bu <= 0.675:
                ft = clamp((bu - 0.24) / 0.44)
                blend(px, lerp(34, 16, ft), lerp(197, 210, ft), lerp(94, 160, ft), a_inner)

            # Anti-aliased charging lightning bolt (2x2 supersample)
            bolt_hits = 0
            for sy in (-0.25, 0.25):
                for sx in (-0.25, 0.25):
                    su = 0.5 + ((x + 0.5 + sx - ox) / s - 0.5) / scale
                    sv = 0.5 + ((y + 0.5 + sy - oy) / s - 0.5) / scale
                    if point_in_poly(su, sv, bolt_norm):
                        bolt_hits += 1
            if bolt_hits > 0:
                # Subtle dark contrast behind bolt then crisp bright gold/white bolt
                ba = bolt_hits / 4.0
                blend(px, 250, 204, 21, ba)

            idx = (y * width + x) * 4
            buf[idx] = int(round(clamp(px[0], 0, 255)))
            buf[idx + 1] = int(round(clamp(px[1], 0, 255)))
            buf[idx + 2] = int(round(clamp(px[2], 0, 255)))
            buf[idx + 3] = int(round(clamp(px[3] * 255.0, 0, 255)))
    return bytes(buf)


def png_chunk(chunk_type: bytes, data: bytes) -> bytes:
    crc = zlib.crc32(chunk_type + data) & 0xFFFFFFFF
    return struct.pack(">I", len(data)) + chunk_type + data + struct.pack(">I", crc)


def encode_png(width: int, height: int, rgba: bytes) -> bytes:
    raw_rows = bytearray()
    stride = width * 4
    for y in range(height):
        raw_rows.append(0)  # Filter type None
        raw_rows.extend(rgba[y * stride : (y + 1) * stride])
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    idat = zlib.compress(bytes(raw_rows), level=9)
    return (
        b"\x89PNG\r\n\x1a\n"
        + png_chunk(b"IHDR", ihdr)
        + png_chunk(b"IDAT", idat)
        + png_chunk(b"IEND", b"")
    )


def write_ico(path: Path, sizes: list[int]) -> None:
    png_entries = []
    for sz in sizes:
        rgba = render_icon_rgba(sz, sz, opaque_bg=False)
        png_entries.append((sz, encode_png(sz, sz, rgba)))

    header = struct.pack("<HHH", 0, 1, len(png_entries))
    offset = 6 + 16 * len(png_entries)
    dir_entries = bytearray()
    blobs = bytearray()
    for sz, blob in png_entries:
        dim = 0 if sz >= 256 else sz
        dir_entries.extend(
            struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(blob), offset)
        )
        blobs.extend(blob)
        offset += len(blob)

    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(header + bytes(dir_entries) + bytes(blobs))


def write_png(path: Path, width: int, height: int, opaque_bg: bool) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    rgba = render_icon_rgba(width, height, opaque_bg=opaque_bg)
    path.write_bytes(encode_png(width, height, rgba))


def main() -> None:
    os.chdir(ROOT)
    ico_path = ROOT / "assets" / "app.ico"
    write_ico(ico_path, [16, 24, 32, 48, 64, 256])

    msix_assets = ROOT / "packaging" / "msix" / "Assets"
    write_png(msix_assets / "Square44x44Logo.png", 44, 44, opaque_bg=False)
    write_png(msix_assets / "Square150x150Logo.png", 150, 150, opaque_bg=True)
    write_png(msix_assets / "Wide310x150Logo.png", 310, 150, opaque_bg=True)
    write_png(msix_assets / "StoreLogo.png", 50, 50, opaque_bg=True)
    print(f"Generated {ico_path} and MSIX PNG assets in {msix_assets}")


if __name__ == "__main__":
    main()
