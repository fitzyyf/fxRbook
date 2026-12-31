#!/usr/bin/env python3
"""生成阅伴 macOS 图标 AppIcon.icns（纯 Python stdlib 像素绘制 + iconutil）。"""
import math
import os
import struct
import subprocess
import sys
import zlib


def write_png(path, w, h, rgba):
    def chunk(kind, data):
        c = struct.pack(">I", len(data)) + kind + data
        c += struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)
        return c

    raw = bytearray()
    for y in range(h):
        raw.append(0)
        raw.extend(rgba[y * w * 4:(y + 1) * w * 4])
    png = b"\x89PNG\r\n\x1a\n"
    png += chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0))
    png += chunk(b"IDAT", zlib.compress(bytes(raw), 9))
    png += chunk(b"IEND", b"")
    with open(path, "wb") as f:
        f.write(png)


def blend(buf, idx, c, a):
    a = max(0.0, min(1.0, a))
    for k in range(3):
        buf[idx + k] = int(round(buf[idx + k] * (1.0 - a) + c[k] * a))
    buf[idx + 3] = 255


def in_round_rect(x, y, x0, y0, w, h, r):
    if x < x0 or x > x0 + w or y < y0 or y > y0 + h:
        return False
    cx = min(max(x, x0 + r), x0 + w - r)
    cy = min(max(y, y0 + r), y0 + h - r)
    return (x - cx) ** 2 + (y - cy) ** 2 <= r * r


def draw_icon(size):
    s = float(size)
    buf = bytearray([0, 0, 0, 0] * (size * size))
    # 超采样近似（按小格覆盖 alpha）
    inset = s * 0.05
    side = s * 0.90
    rad = s * 0.22

    for y in range(size):
        for x in range(size):
            fx, fy = x + 0.5, y + 0.5
            if not in_round_rect(fx, fy, inset, inset, side, side, rad):
                continue
            t = (fy - inset) / side
            # 青瓷深绿到墨蓝渐变背景
            bg = (
                int(36 * (1 - t) + 22 * t),
                int(116 * (1 - t) + 78 * t),
                int(108 * (1 - t) + 84 * t),
            )
            idx = (y * size + x) * 4
            blend(buf, idx, bg, 1.0)

            # 暖色书页光环背景圆
            dx, dy = fx - s * 0.5, fy - s * 0.42
            dist = math.sqrt(dx * dx + dy * dy)
            if dist < s * 0.34:
                glow = max(0.0, 1.0 - dist / (s * 0.34)) * 0.16
                blend(buf, idx, (255, 226, 160), glow)

            # 打开的书：左右两页（柔和四边形用圆角矩形近似 + 书脊中缝）
            page_l = in_round_rect(fx, fy, s * 0.20, s * 0.28, s * 0.29, s * 0.45, s * 0.04)
            page_r = in_round_rect(fx, fy, s * 0.51, s * 0.28, s * 0.29, s * 0.45, s * 0.04)
            if page_l or page_r:
                pg = (250, 247, 238) if page_l else (243, 238, 225)
                blend(buf, idx, pg, 1.0)
            # 书页暗部厚度底边
            base_l = in_round_rect(fx, fy, s * 0.19, s * 0.70, s * 0.30, s * 0.045, s * 0.018)
            base_r = in_round_rect(fx, fy, s * 0.51, s * 0.70, s * 0.30, s * 0.045, s * 0.018)
            if base_l or base_r:
                blend(buf, idx, (210, 200, 180), 1.0)
            # 书页上的文字横线
            for row in range(4):
                ly = s * (0.35 + row * 0.075)
                if ly < fy < ly + s * 0.018:
                    if s * 0.255 < fx < s * 0.445 or s * 0.555 < fx < s * 0.745:
                        blend(buf, idx, (180, 172, 158), 0.85)

            # 琥珀色书签缎带（右侧垂下）与声波圆点（多角色伴读寓意）
            ribbon = in_round_rect(fx, fy, s * 0.62, s * 0.23, s * 0.06, s * 0.34, s * 0.012)
            if ribbon:
                blend(buf, idx, (240, 166, 60), 1.0)
            # 左侧两颗声波点
            for cx_s, cy_s, r_s in [(0.22, 0.82, 0.022), (0.29, 0.82, 0.022), (0.36, 0.82, 0.022)]:
                d2 = (fx - s * cx_s) ** 2 + (fy - s * cy_s) ** 2
                if d2 <= (s * r_s) ** 2:
                    blend(buf, idx, (255, 209, 115), 1.0)
    return bytes(buf)


def main():
    root = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
    build_dir = os.path.join(root, "build")
    iconset = os.path.join(build_dir, "AppIcon.iconset")
    os.makedirs(iconset, exist_ok=True)
    specs = [
        (16, "icon_16x16.png"),
        (32, "icon_16x16@2x.png"),
        (32, "icon_32x32.png"),
        (64, "icon_32x32@2x.png"),
        (128, "icon_128x128.png"),
        (256, "icon_128x128@2x.png"),
        (256, "icon_256x256.png"),
        (512, "icon_256x256@2x.png"),
        (512, "icon_512x512.png"),
        (1024, "icon_512x512@2x.png"),
    ]
    for px, name in specs:
        write_png(os.path.join(iconset, name), px, px, draw_icon(px))
    icns_path = os.path.join(build_dir, "AppIcon.icns")
    subprocess.run(["iconutil", "-c", "icns", iconset, "-o", icns_path], check=True)
    print(f"生成图标：{icns_path}")


if __name__ == "__main__":
    main()
