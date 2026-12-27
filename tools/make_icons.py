"""生成 ArkPlan 应用图标的三个候选方案，并导出多尺寸 PNG / ICO / 对比图。

用法：
    python tools/make_icons.py            # 生成候选与对比图
    python tools/make_icons.py --install  # 额外把 A 方案写入 crates/gui/icons

设计约束：16px 可辨、无细线与小字、无复杂渐变、浅色/深色任务栏均可、
使用主界面主色系（--primary #3b74ff）。
"""

import argparse
import os
from PIL import Image, ImageDraw, ImageFont

PRIMARY = (59, 116, 255, 255)      # --primary #3b74ff
LIGHT = (150, 186, 255, 255)       # 主色浅调（轨道/次要元素）
DEEP = (32, 78, 199, 255)          # 主色深调

SS = 8  # 超采样倍数，保证小尺寸边缘干净


def new_canvas(n):
    img = Image.new("RGBA", (n * SS, n * SS), (0, 0, 0, 0))
    return img, ImageDraw.Draw(img)


def draw_bars(n):
    """方案 A：三段阶梯条 —— 三条"额度层级"横条，由短到长，像用量柱状图。"""
    img, d = new_canvas(n)
    s = n * SS
    pad = 0.12 * s
    inner_w = s - 2 * pad
    bar_h = 0.18 * s
    gap = 0.11 * s
    widths = [0.58, 0.79, 1.0]
    top = pad
    for i, w in enumerate(widths):
        y0 = top + i * (bar_h + gap)
        d.rounded_rectangle(
            [pad, y0, pad + inner_w * w, y0 + bar_h],
            radius=bar_h / 2,
            fill=PRIMARY,
        )
    return img


def draw_gauge(n):
    """方案 B：开口量环 —— 单一 270° 表盘，已用段实心、剩余段浅色轨道。"""
    img, d = new_canvas(n)
    s = n * SS
    stroke = 0.20 * s
    box = [stroke / 2 + 0.02 * s, stroke / 2 + 0.02 * s,
           s - stroke / 2 - 0.02 * s, s - stroke / 2 - 0.02 * s]
    # 开口朝下：135° → 45°（顺时针 270°）
    d.arc(box, start=135, end=405, fill=LIGHT, width=int(stroke))
    d.arc(box, start=135, end=135 + 270 * 0.62, fill=PRIMARY, width=int(stroke))
    # 两个端点用圆头补齐，避免 16px 下的断口显得脏
    r = stroke / 2
    import math
    for ang in (135, 135 + 270 * 0.62):
        cx = (box[0] + box[2]) / 2 + math.cos(math.radians(ang)) * (box[2] - box[0]) / 2
        cy = (box[1] + box[3]) / 2 + math.sin(math.radians(ang)) * (box[3] - box[1]) / 2
        d.ellipse([cx - r, cy - r, cx + r, cy + r], fill=PRIMARY if ang != 135 else LIGHT)
    return img


def draw_bucket(n):
    """方案 C：额度容器 —— 圆角容器内按比例填充水位，直观表达"剩余额度"。"""
    img, d = new_canvas(n)
    s = n * SS
    pad = 0.13 * s
    box = [pad, pad, s - pad, s - pad]
    r = 0.20 * s
    d.rounded_rectangle(box, radius=r, fill=LIGHT)
    fill_top = box[1] + (box[3] - box[1]) * 0.42
    # 底部填充：用圆角矩形绘制后裁掉上半部分，保证下缘与容器同心圆角
    overlay = Image.new("RGBA", img.size, (0, 0, 0, 0))
    od = ImageDraw.Draw(overlay)
    od.rounded_rectangle(box, radius=r, fill=PRIMARY)
    mask = Image.new("L", img.size, 0)
    md = ImageDraw.Draw(mask)
    md.rectangle([0, fill_top, img.size[0], img.size[1]], fill=255)
    img.alpha_composite(Image.composite(overlay, Image.new("RGBA", img.size, (0, 0, 0, 0)), mask))
    return img


CONCEPTS = [
    ("A-stairs", "三段阶梯条", draw_bars,
     "三条递增横条＝5 小时/周/月三层额度，与托盘三层结构同构但不重复圆环；纯色块，16px 最稳。"),
    ("B-gauge", "开口量环", draw_gauge,
     "单环 270° 表盘，实心段＝已用量；最直白表达「用量」，但与托盘圆环视觉最接近。"),
    ("C-bucket", "额度容器", draw_bucket,
     "圆角容器内按比例填充，表达「剩余额度」；块面最大、对比最强，16px 略像普通方块。"),
]


def render(fn, n):
    img = fn(n)
    return img.resize((n, n), Image.LANCZOS)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--install", action="store_true", help="把 A 方案写入 crates/gui/icons")
    ap.add_argument("--out", default="icon-candidates")
    args = ap.parse_args()

    here = os.path.dirname(os.path.abspath(__file__))
    root = os.path.dirname(here)
    out_dir = args.out if os.path.isabs(args.out) else os.path.join(root, args.out)
    os.makedirs(out_dir, exist_ok=True)

    sizes = [16, 32, 48, 256]
    rendered = {}
    for slug, name, fn, _desc in CONCEPTS:
        for n in sizes:
            img = render(fn, n)
            img.save(os.path.join(out_dir, f"{slug}-{n}.png"))
            if n == 256:
                img.save(os.path.join(out_dir, f"{slug}.png"))
                rendered[slug] = img

    # 对比图：白底 / 深底两组，行＝尺寸，列＝方案
    rows, cols = len(sizes), len(CONCEPTS)
    pad, title_h = 18, 46
    cell = 168
    w = pad + cols * (cell + pad)
    h = title_h + 2 * (title_h + rows * (cell + 10) + pad)
    sheet = Image.new("RGB", (w, h), (245, 246, 248))
    d = ImageDraw.Draw(sheet)
    try:
        font = ImageFont.truetype("msyh.ttc", 15)
        font_small = ImageFont.truetype("msyh.ttc", 12)
    except Exception:
        font = font_small = ImageFont.load_default()

    y = 12
    for theme_bg, theme_label in [((245, 246, 248), "浅色任务栏"), ((32, 33, 36), "深色任务栏")]:
        d.rectangle([pad // 2, y, w - pad // 2, h - y], fill=theme_bg)
        fg = (30, 32, 36) if theme_bg[0] > 128 else (232, 234, 237)
        d.text((pad, y + 8), theme_label, font=font, fill=fg)
        yy = y + title_h
        for n in sizes:
            xx = pad
            for slug, _name, _fn, _desc in CONCEPTS:
                if n <= 48:
                    icon = render(next(f for s, _n, f, _x in CONCEPTS if s == slug), n)
                else:
                    icon = rendered[slug].resize((n, n), Image.LANCZOS)
                ix = xx + (cell - n) // 2
                iy = yy + (cell - n) // 2
                sheet.paste(icon, (ix, iy), icon)
                xx += cell + pad
            yy += cell + 10
        y += title_h + rows * (cell + 10) + pad

    sheet.save(os.path.join(out_dir, "compare.png"))
    print(f"候选图标已导出到 {out_dir}")

    if args.install:
        icons_dir = os.path.join(root, "crates", "gui", "icons")
        os.makedirs(icons_dir, exist_ok=True)
        master = render(CONCEPTS[0][2], 256)
        master.save(os.path.join(icons_dir, "icon.png"))
        master.save(os.path.join(icons_dir, "icon.ico"), sizes=[(s, s) for s in sizes])
        print(f"已写入 {icons_dir}\\icon.ico（16/32/48/256）与 icon.png(256)")


if __name__ == "__main__":
    main()
