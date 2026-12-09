"""narou.rs GUI のアイコン (PNG / ICO) を標準ライブラリのみで生成する。

デザイン: 青→緑グラデーションの角丸背景に、白い「N」と栞を重ねた単純な図形。
生成物は gui/src-tauri/icons/ に置く。
"""

import struct
import zlib
from pathlib import Path

OUT = Path(__file__).resolve().parent.parent / "src-tauri" / "icons"


def render(size: int):
    """(r,g,b,a) の行リストを返す。"""
    rows = []
    for y in range(size):
        row = []
        v = y / max(size - 1, 1)
        for x in range(size):
            u = x / max(size - 1, 1)
            # 角丸判定: 矩形 [m, 1-m] の四隅を半径 r の円で丸める。
            m = 0.06
            r = 0.18
            if u < m or u > 1 - m or v < m or v > 1 - m:
                row.append((0, 0, 0, 0))
                continue
            if not (m + r <= u <= 1 - m - r or m + r <= v <= 1 - m - r):
                ccx = m + r if u < 0.5 else 1 - m - r
                ccy = m + r if v < 0.5 else 1 - m - r
                if (u - ccx) ** 2 + (v - ccy) ** 2 > r * r:
                    row.append((0, 0, 0, 0))
                    continue
            # 対角グラデーション: 左上 #2563eb → 右下 #0d9488
            t = (u + v) / 2
            cr = int(0x25 + (0x0D - 0x25) * t)
            cg = int(0x63 + (0x94 - 0x63) * t)
            cb = int(0xEB + (0x88 - 0xEB) * t)
            # 白い N (左棒・斜め・右棒)
            left = 0.30 <= u <= 0.42
            right = 0.58 <= u <= 0.70
            diag_top = 0.42 + (u - 0.42) * (0.58 - 0.42) / max(0.58 - 0.42, 1e-9)
            diag = False
            if 0.42 < u < 0.58:
                center = 0.30 + (u - 0.42) / (0.58 - 0.42) * 0.40
                diag = abs(v - (center + 0.05)) < 0.11
            if (left or right) and 0.30 <= v <= 0.70:
                cr, cg, cb = 255, 255, 255
            elif diag and 0.30 <= v <= 0.70:
                cr, cg, cb = 255, 255, 255
            # 栞 (右下のオレンジ三角リボン)
            if 0.66 <= u <= 0.82 and 0.62 <= v <= 0.82:
                notch = v > 0.72 and abs(u - 0.74) < (v - 0.72) * 0.8
                if not notch:
                    cr, cg, cb = 0xF5, 0x9E, 0x0B
            row.append((cr, cg, cb, 255))
        rows.append(row)
    return rows


def downscale(rows, size):
    src = len(rows)
    out = []
    for y in range(size):
        sy = min(int(y * src / size), src - 1)
        row = []
        for x in range(size):
            sx = min(int(x * src / size), src - 1)
            row.append(rows[sy][sx])
        out.append(row)
    return out


def png_bytes(rows) -> bytes:
    h = len(rows)
    w = len(rows[0])
    raw = bytearray()
    for row in rows:
        raw.append(0)
        for r, g, b, a in row:
            raw += bytes((r, g, b, a))

    def chunk(tag: bytes, data: bytes) -> bytes:
        c = struct.pack(">I", len(data)) + tag + data
        c += struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)
        return c

    ihdr = struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", zlib.compress(bytes(raw), 9))
        + chunk(b"IEND", b"")
    )


def ico_bytes(images) -> bytes:
    header = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    entries = b""
    data = b""
    for rows in images:
        size = len(rows)
        payload = png_bytes(rows)
        w = 0 if size >= 256 else size
        entries += struct.pack(
            "<BBBBHHII", w, w, 0, 0, 1, 32, len(payload), offset
        )
        data += payload
        offset += len(payload)
    return header + entries + data


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    base = render(512)
    sizes = {
        "32x32.png": 32,
        "128x128.png": 128,
        "128x128@2x.png": 256,
        "icon.png": 512,
    }
    rendered = {}
    for name, size in sizes.items():
        rows = base if size == 512 else downscale(base, size)
        rendered[size] = rows
        (OUT / name).write_bytes(png_bytes(rows))
        print(f"wrote {name}")
    ico_images = [
        rendered.get(s) or downscale(base, s) for s in (256, 128, 64, 48, 32, 16)
    ]
    (OUT / "icon.ico").write_bytes(ico_bytes(ico_images))
    print("wrote icon.ico")


if __name__ == "__main__":
    main()
