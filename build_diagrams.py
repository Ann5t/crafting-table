# -*- coding: utf-8 -*-
"""生成需求文档中的架构图与时序图（Pillow 绘制，2x 超采样）。"""
from PIL import Image, ImageDraw, ImageFont
import math
import os

BASE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(BASE, "assets")
os.makedirs(OUT, exist_ok=True)

FONT_DIR = os.path.join(os.environ["WINDIR"], "Fonts")
S = 2  # supersample

INK = "#111827"
MUTED = "#6B7280"
LINE = "#D1D5DB"
BG = "#FFFFFF"

BLUE = "#1D4ED8"
BLUE_L = "#EFF6FF"
BLUE_B = "#93C5FD"
GREEN = "#047857"
GREEN_L = "#ECFDF5"
GREEN_B = "#86EFAC"
AMBER = "#B45309"
AMBER_L = "#FFFBEB"
AMBER_B = "#FCD34D"
VIOLET = "#6D28D9"
VIOLET_L = "#F5F3FF"
VIOLET_B = "#C4B5FD"


def font(size, bold=False):
    name = "msyhbd.ttc" if bold else "msyh.ttc"
    return ImageFont.truetype(os.path.join(FONT_DIR, name), int(size * S))


def canvas(w, h):
    img = Image.new("RGB", (w * S, h * S), BG)
    return img, ImageDraw.Draw(img)


def save(img, w, h, name):
    img = img.resize((w, h), Image.LANCZOS)
    path = os.path.join(OUT, name)
    img.save(path, "PNG")
    print("saved", path, os.path.getsize(path))


def rbox(d, x1, y1, x2, y2, fill, outline, width=1, r=10):
    d.rounded_rectangle([x1 * S, y1 * S, x2 * S, y2 * S], radius=int(r * S),
                        fill=fill, outline=outline, width=max(1, int(width * S)))


def txt(d, x, y, s, size=12, bold=False, color=INK, anchor="la", halo=False):
    d.text((x * S, y * S), s, font=font(size, bold), fill=color, anchor=anchor,
           stroke_width=int(2.2 * S) if halo else 0, stroke_fill=BG)


def ctext(d, cx, y, s, size=12, bold=False, color=INK):
    d.text((cx * S, y * S), s, font=font(size, bold), fill=color, anchor="mt")


def wrap(d, s, fnt, max_w):
    lines, cur = [], ""
    for ch in s:
        if ch == "\n":
            lines.append(cur)
            cur = ""
            continue
        if d.textlength(cur + ch, font=fnt) > max_w * S:
            lines.append(cur)
            cur = ch
        else:
            cur += ch
    lines.append(cur)
    return lines


def para(d, x, y, s, max_w, size=11, bold=False, color=INK, leading=17):
    f = font(size, bold)
    for i, ln in enumerate(wrap(d, s, f, max_w)):
        d.text((x * S, (y + i * leading) * S), ln, font=f, fill=color, anchor="la")
    return y + len(wrap(d, s, f, max_w)) * leading


def arrow(d, x1, y1, x2, y2, color=MUTED, width=1.6, head=8, dash=None):
    lw = max(1, int(width * S))
    if dash:
        total = math.hypot(x2 - x1, y2 - y1)
        if total == 0:
            return
        ux, uy = (x2 - x1) / total, (y2 - y1) / total
        on_len, off_len = dash
        pos, on = 0.0, True
        while pos < total - head:
            seg = min(on_len if on else off_len, total - head - pos)
            if on and seg > 0:
                d.line([int((x1 + ux * pos) * S), int((y1 + uy * pos) * S),
                        int((x1 + ux * (pos + seg)) * S), int((y1 + uy * (pos + seg)) * S)],
                       fill=color, width=lw)
            pos += seg
            on = not on
    else:
        d.line([x1 * S, y1 * S, x2 * S, y2 * S], fill=color, width=lw)
    ang = math.atan2(y2 - y1, x2 - x1)
    for sign in (1, -1):
        a = ang + sign * math.radians(26)
        d.line([x2 * S, y2 * S, (x2 - head * math.cos(a)) * S, (y2 - head * math.sin(a)) * S],
               fill=color, width=lw)


# ---------------------------------------------------------------- 图 1 拓扑
def topology():
    W, H = 1000, 644
    img, d = canvas(W, H)

    # ---- 用户侧
    rbox(d, 24, 52, 284, 200, AMBER_L, AMBER_B, 1.4, 12)
    txt(d, 40, 62, "用 户 侧", 11.5, True, AMBER)
    txt(d, 40, 86, "你（唯一的人类）", 13, True, INK)
    para(d, 40, 112, "浏览器控制台 / 手机 IM / CLI，\n任意终端接入", 228, 10, False, MUTED, 17)
    rbox(d, 40, 156, 268, 188, "#FFFFFF", AMBER_B, 1, 8)
    ctext(d, 154, 164, "对话对象始终只有 1 个主 Agent", 10, True, AMBER)

    # ---- 关键设计
    rbox(d, 24, 218, 284, 352, "#FFFFFF", LINE, 1.2, 12)
    txt(d, 40, 228, "三条关键设计", 11.5, True, BLUE)
    para(d, 40, 252, "① 节点主动外联，不要求公网 IP\n② 能力即工具，AI 自主选节点\n③ 危险动作过策略引擎，全程留痕",
         228, 10, False, MUTED, 30)

    # ---- 云端
    rbox(d, 344, 26, 806, 352, BLUE_L, BLUE_B, 1.6, 16)
    txt(d, 362, 36, "阿里云 ECS · 公网 IP · 仅开放 443", 11.5, True, BLUE)
    txt(d, 790, 36, "Hub 主节点", 10.5, True, BLUE, anchor="ra")

    cells = [
        ("接入网关", "WSS / REST · mTLS"),
        ("认证与设备管理", "账号密码 · 2FA · 证书"),
        ("Agent 运行时", "会话 · 工具调用 · 计划"),
        ("任务编排与调度", "能力匹配 · 队列 · 重试"),
        ("能力注册表", "OS / 软件 / 标签"),
        ("审计与可观测", "全链路日志 · 回放"),
    ]
    x0, y0, cw, ch, gx, gy = 362, 68, 210, 80, 12, 11
    for i, (t, sub) in enumerate(cells):
        cx = x0 + (i % 2) * (cw + gx)
        cy = y0 + (i // 2) * (ch + gy)
        rbox(d, cx, cy, cx + cw, cy + ch, "#FFFFFF", BLUE_B, 1, 8)
        txt(d, cx + 12, cy + 14, t, 11.5, True, INK)
        txt(d, cx + 12, cy + 44, sub, 9.5, False, MUTED)

    # ---- 存储
    store = [
        (68, 84, "PostgreSQL", "元数据 / 任务 / 审计", VIOLET),
        (164, 84, "对象存储 OSS", "产物 / 大文件 / 截图", VIOLET),
        (260, 84, "监控告警", "心跳 / 失败 / 异常", VIOLET),
    ]
    for y, h, title, sub, col in store:
        rbox(d, 828, y, 976, y + h, VIOLET_L, VIOLET_B, 1.2, 10)
        txt(d, 842, y + 12, title, 11, True, col)
        txt(d, 842, y + 38, sub, 9, False, MUTED)
        arrow(d, 806, y + h / 2, 826, y + h / 2, MUTED, 1.4, head=6, dash=(5, 4))

    # ---- 节点
    nodes = [
        (24, "Windows 11 笔记本 · x64", GREEN, GREEN_L, GREEN_B,
         ["工程软件：CAE / EDA / CAD", "截图 · 录屏 · 鼠标键盘", "必须处于用户登录会话"]),
        (336, "树莓派 5 · ARM64", BLUE, "#F5F9FF", BLUE_B,
         ["GPIO / I2C / SPI / UART", "交叉编译与板端部署", "摄像头 · 7×24 在线"]),
        (648, "Linux 迷你主机 · x64", VIOLET, VIOLET_L, VIOLET_B,
         ["长任务：编译 / 下载 / 压测", "Docker 与数据盘", "家庭内网常开"]),
    ]
    for x, title, col, fill, border, items in nodes:
        rbox(d, x, 424, x + 284, 576, fill, border, 1.4, 12)
        txt(d, x + 14, 434, title, 11.5, True, col)
        yy = 462
        for it in items:
            txt(d, x + 14, yy, "· " + it, 10, False, MUTED)
            yy += 20
        rbox(d, x + 14, 530, x + 270, 562, "#FFFFFF", border, 1, 8)
        ctext(d, x + 142, 539, "nexus-node 常驻进程", 9.5, True, col)

    # ---- 连线：节点 → 汇聚线 → Hub
    bus_y = 388
    d.line([166 * S, bus_y * S, 790 * S, bus_y * S], fill=MUTED, width=max(1, int(1.8 * S)))
    for x in (166, 478, 790):
        d.line([x * S, 422 * S, x * S, bus_y * S], fill=MUTED, width=max(1, int(1.8 * S)))
        d.ellipse([(x - 3) * S, (bus_y - 3) * S, (x + 3) * S, (bus_y + 3) * S], fill=MUTED)
    arrow(d, 478, bus_y, 478, 356, MUTED, 1.8)

    # ---- 用户 → Hub
    arrow(d, 286, 120, 342, 120, MUTED, 1.8)
    txt(d, 291, 96, "HTTPS 443", 8.5, False, MUTED, halo=True)

    txt(d, 24, 596, "节点 → Hub：节点主动外联 WSS 443（mTLS 设备证书 · 心跳 5s · 断线重连），家庭/公司内网设备无需公网 IP 或端口映射。",
        9, False, MUTED)
    txt(d, 24, 614, "文  件：单个 ≥ 50 MB 时由 Hub 下发 OSS 预签名 URL，节点直传，节省 ECS 带宽与转发时延。",
        9, False, MUTED)
    save(img, W, H, "topology.png")


# ---------------------------------------------------------------- 图 2 时序
def sequence():
    W, H = 1000, 640
    img, d = canvas(W, H)
    actors = [
        (118, "用户（你）", AMBER_L, AMBER, AMBER_B),
        (315, "Hub · 主 Agent", BLUE_L, BLUE, BLUE_B),
        (510, "调度与策略引擎", BLUE_L, BLUE, BLUE_B),
        (700, "Windows 节点", GREEN_L, GREEN, GREEN_B),
        (880, "工程软件", VIOLET_L, VIOLET, VIOLET_B),
    ]
    top, bot = 28, 540
    for x, name, fill, col, border in actors:
        rbox(d, x - 84, top, x + 84, top + 40, fill, border, 1.2, 8)
        ctext(d, x, top + 12, name, 11, True, col)
        y = top + 40
        while y < bot:
            d.line([x * S, y * S, x * S, min(y + 6, bot) * S], fill=LINE, width=int(1.2 * S))
            y += 12

    msgs = [
        (96, 0, 1, "① 自然语言：用 ANSYS 跑这个模型，出应力云图", False, INK),
        (134, 1, 0, "计划 + 预估 25 分钟，确认后执行？", True, MUTED),
        (174, 1, 2, "② 能力匹配：os=windows AND has:ansys", False, INK),
        (210, 2, 1, "候选 NB-01 · 在线 · 空闲 · 许可证可用", True, MUTED),
        (252, 1, 3, "③ job.submit(adapter=ansys, 文件, 参数)", False, INK),
        (294, 3, 4, "④ 启动求解 / 加载模型", False, INK),
        (332, 4, 3, "日志 · 进度 · 中间结果", True, MUTED),
        (374, 3, 1, "⑤ 流式事件：stdout / 截图 / 进度 30%", True, GREEN),
        (412, 1, 0, "进度播报 + 关键截图（可随时中断）", True, MUTED),
        (454, 3, 1, "⑥ 完成：artifact(云图.png, report.pdf)", False, GREEN),
        (500, 1, 0, "⑦ 结果摘要 + 图片 + 复现命令", True, INK),
    ]
    for y, a, b, label, dashed, color in msgs:
        x1, x2 = actors[a][0], actors[b][0]
        sgn = 1 if x2 > x1 else -1
        arrow(d, x1 + sgn * 4, y, x2 - sgn * 4, y, color, 1.5, head=7,
              dash=(6, 4) if dashed else None)
        left, right = min(x1, x2), max(x1, x2)
        tw = d.textlength(label, font=font(10)) / S
        x = left + (right - left - tw) / 2 if right - left > tw + 16 else left + 8
        txt(d, x, y - 17, label, 10, not dashed, color, halo=True)

    d.line([36 * S, 566 * S, 964 * S, 566 * S], fill=LINE, width=int(1 * S))
    txt(d, 36, 582, "全程只有一个会话：用户只看到主 Agent 的进展与结果；节点侧只执行确定性原语，不产生独立对话。",
        10, False, MUTED)
    txt(d, 36, 606, "任何时刻可「取消」：主 Agent 下发 job.cancel，节点终止进程、回收临时文件并回报清理结果。",
        10, False, MUTED)
    save(img, W, H, "sequence.png")


if __name__ == "__main__":
    topology()
    sequence()
