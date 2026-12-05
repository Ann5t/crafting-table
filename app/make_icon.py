# -*- coding: utf-8 -*-
"""给桌面壳画一个图标：深色底 + 绿色斜杠，和设计语言一致。"""

import os

from PIL import Image, ImageDraw, ImageFont

SIZE = 512
BG = (10, 11, 13, 255)
LINE = (28, 32, 37, 255)
GREEN = (63, 185, 80, 255)
TEXT = (217, 222, 228, 255)

img = Image.new("RGBA", (SIZE, SIZE), BG)
d = ImageDraw.Draw(img)

# 圆角方框
margin = 28
d.rounded_rectangle(
    [margin, margin, SIZE - margin, SIZE - margin],
    radius=96,
    outline=LINE,
    width=6,
    fill=(14, 16, 19, 255),
)

# 绿色斜杠（终端提示符的感觉）
d.line([(170, 356), (250, 176)], fill=GREEN, width=34)

# 右侧两条横线，像输出
d.rounded_rectangle([286, 190, 372, 214], radius=12, fill=TEXT)
d.rounded_rectangle([286, 250, 342, 274], radius=12, fill=(121, 129, 140, 255))

out_dir = os.path.join(os.path.dirname(__file__), "..", "desktop", "icons")
out_dir = os.path.abspath(out_dir)
os.makedirs(out_dir, exist_ok=True)

png = os.path.join(out_dir, "icon.png")
ico = os.path.join(out_dir, "icon.ico")
img.save(png)
img.save(ico, sizes=[(16, 16), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])
print("written", png, ico)
