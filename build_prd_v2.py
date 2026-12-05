# -*- coding: utf-8 -*-
"""生成 PRD v0.2：功能清单式、可批注的版本。"""
import os

from docx import Document
from docx.enum.text import WD_ALIGN_PARAGRAPH, WD_TAB_ALIGNMENT
from docx.shared import Cm, Pt, RGBColor

import build_docx as bd
from features import MODULES, FEATURES, M0, NOT_DO, OPEN_QUESTIONS, stats

BASE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(BASE, "PRD-功能清单-v0.2.docx")

TOTAL = len(FEATURES)
P0 = sum(1 for f in FEATURES if f[3] == "P0")


def setup(doc):
    sec = doc.sections[0]
    sec.page_width = Cm(21)
    sec.page_height = Cm(29.7)
    sec.top_margin = Cm(2.2)
    sec.bottom_margin = Cm(2.0)
    sec.left_margin = Cm(2.2)
    sec.right_margin = Cm(2.2)
    sec.header_distance = Cm(1.2)
    sec.footer_distance = Cm(1.1)

    normal = doc.styles["Normal"]
    bd.set_style_font(normal, bd.LATIN, bd.SONG, 10.5, color=bd.DARK)
    normal.paragraph_format.line_spacing = 1.45
    normal.paragraph_format.space_after = Pt(5)

    for name, conf in (("Heading 1", (bd.HEI, bd.HEI, 16, True, bd.NAVY)),
                       ("Heading 2", (bd.HEI, bd.HEI, 12.5, True, bd.BLUE2))):
        st = doc.styles[name]
        bd.set_style_font(st, conf[0], conf[1], conf[2], bold=conf[3], color=conf[4])
        st.paragraph_format.line_spacing = 1.2


def h1(doc, text):
    p = bd.add_heading(doc, 1, text)
    p.paragraph_format.space_before = Pt(13)
    p.paragraph_format.space_after = Pt(6)
    return p


def build():
    doc = Document()
    setup(doc)

    # ---------------------------------------------------------- 标题区
    p = doc.add_paragraph()
    p.paragraph_format.space_after = Pt(2)
    r = p.add_run("P R O D U C T   R E Q U I R E M E N T S   ·   v 0 . 2")
    bd.set_run_font(r, bd.HEI, bd.HEI, 8.5, bold=True, color=bd.LIGHT)

    p = doc.add_paragraph()
    p.paragraph_format.space_before = Pt(6)
    p.paragraph_format.space_after = Pt(2)
    r = p.add_run("Nexus 中枢 · 功能清单")
    bd.set_run_font(r, bd.HEI, bd.HEI, 26, bold=True, color=bd.NAVY)

    p = doc.add_paragraph()
    p.paragraph_format.space_after = Pt(10)
    r = p.add_run(f"{TOTAL} 项功能，按你的取舍增删改查")
    bd.set_run_font(r, bd.HEI, bd.HEI, 12, color=bd.BLUE2)

    p = doc.add_paragraph()
    bd.para_border(p, "bottom", "1D4ED8", 10, 2)
    p.paragraph_format.space_after = Pt(12)

    bd.add_paragraph(
        doc,
        "一台永远在线的云端机器 + 装在你每台设备上的同一个程序。"
        "从任何一台设备开口，它就在离你最近的那台上把事办了；它记得你的项目与偏好；"
        "你不说话的时候，它也在替你盯着。",
        size=10.5, color=RGBColor(0x47, 0x55, 0x69), space_after=14)

    # ---------------------------------------------------------- 怎么用
    bd.add_quote(doc, "怎么用这份文档：① 每条都有编号（A-01…），你只需要在最后一列写"
                      "「留 / 删 / 改：xxx」；② P0 = 不做就没有产品，P1 = 第二阶段，P2 = 以后再说；"
                      "③ 拿不准的写「？」，我来给建议；④ 嫌麻烦，直接回一句「按默认来」也行。")

    # ---------------------------------------------------------- 0 变化
    h1(doc, "0 · 这一版改了什么")
    for t in [
        "**架构**：从「云上一个主 Agent 派活给设备」改成「每台设备都能开口、就地执行、共享一份记忆」。",
        "**新增 G 章**：主动智能（值班模式）——就是 dot 那种「你没找它，它也来找你」。",
        "**减负**：原来 100 条细颗粒需求，压成 73 条可勾选的功能，10 分钟能扫完。",
        "**没减的**：安全那一章一条都没删，反而从 8 条加到了 9 条。",
    ]:
        p = doc.add_paragraph()
        p.paragraph_format.left_indent = Cm(0.4)
        p.paragraph_format.space_after = Pt(3)
        bd.add_inline(p, t, size=10.5)

    # ---------------------------------------------------------- 1 原则
    h1(doc, "1 · 三条原则")
    bd.add_table(
        doc,
        ["原则", "一句话", "落在哪些功能上"],
        [
            ["一个你，多个身体", "记忆只有一份，设备只是不同的入口和手", "B-01 ~ B-05、A-02"],
            ["就地执行", "能在这台干就在这台干，不为调度绕一圈网络", "D-01、D-02"],
            ["云端值班", "常开那台不是老板，它负责记事、盯事、喊你", "G-01 ~ G-06、B-05"],
        ],
        widths_cm=[3.4, 8.2, 5.0], body_size=9.2)

    # ---------------------------------------------------------- 2 全景
    h1(doc, "2 · 功能全景")
    st = stats()
    rows = []
    for m in MODULES:
        n, p0 = st[m["key"]]
        rows.append([f"{m['key']} · {m['title']}", str(n), str(p0), m["sub"]])
    rows.append(["合计", str(TOTAL), str(P0), "其中 P0 是首个可用版本的最小集合"])
    bd.add_table(doc, ["模块", "条数", "P0", "一句话"], rows,
                 widths_cm=[4.6, 1.4, 1.2, 9.4], body_size=9.2, align_cols={1, 2})

    bd.add_paragraph(doc, "**如果只做 12 条**（第一个月能跑起来的闭环）：", space_after=3)
    by_id = {f[0]: f for f in FEATURES}
    labels = "、".join(f"{i} {by_id[i][1]}" for i in M0)
    p = doc.add_paragraph()
    p.paragraph_format.left_indent = Cm(0.4)
    bd.add_inline(p, labels, size=9.8, color=RGBColor(0x33, 0x41, 0x55))

    # ---------------------------------------------------------- 3 清单
    h1(doc, "3 · 功能清单")

    first = True
    for m in MODULES:
        bd.add_heading(doc, 2, f"{m['key']} · {m['title']}")
        p = doc.add_paragraph()
        p.paragraph_format.space_after = Pt(6)
        p.paragraph_format.keep_with_next = True
        bd.add_inline(p, m["intro"], size=9.8, color=bd.GRAY)

        body = []
        for (fid, name, desc, prio) in FEATURES:
            if fid[0] != m["key"]:
                continue
            mark = "（示例）留" if (first and fid == "A-01") else ""
            body.append([fid, name, desc, prio, mark])
        bd.add_table(
            doc,
            ["编号", "功能", "能做到什么程度", "优先级", "你的决定"],
            body,
            widths_cm=[1.3, 3.1, 8.4, 1.2, 2.4],
            focus_col=4, body_size=8.7, align_cols={3}, tight=True)
        first = False

    # ---------------------------------------------------------- 4 不做
    h1(doc, "4 · 明确不做")
    bd.add_paragraph(doc, "下面这些不是「以后再做」，是「决定不做」。如果你觉得哪条该做，告诉我。",
                     size=9.8, color=bd.GRAY, space_after=6)
    bd.add_table(doc, ["不做", "原因"], [[a, b] for a, b in NOT_DO],
                 widths_cm=[3.8, 12.6], body_size=9.0, tight=True)

    # ---------------------------------------------------------- 5 问题
    h1(doc, "5 · 三个待定问题")
    bd.add_table(doc, ["编号", "问题", "我的建议"], [[q, a, b] for q, a, b in OPEN_QUESTIONS],
                 widths_cm=[1.4, 6.6, 8.4], body_size=9.0, align_cols={0}, tight=True)

    # ---------------------------------------------------------- 6 交付
    h1(doc, "6 · 批完怎么给我")
    for t in [
        "**最省事**：回一句「按默认来」，我就按 12 条 M0 + P0 开工。",
        "**逐条批**：直接在 Word 改最后一列，或用同目录的 `PRD-功能清单-v0.2.xlsx` 勾选（带筛选和下拉框）。",
        "**加需求**：直接说「再加一条 X」，我补进去、重排编号，再给你一版。",
    ]:
        p = doc.add_paragraph()
        p.paragraph_format.left_indent = Cm(0.4)
        p.paragraph_format.space_after = Pt(2)
        p.paragraph_format.line_spacing = 1.35
        bd.add_inline(p, t, size=9.8)

    p = doc.add_paragraph()
    p.paragraph_format.space_before = Pt(10)
    bd.para_border(p, "top", "D5DCE8", 6, 1)
    r = p.add_run("批注版 · 2026-12-05 · 这一版只求你看得完、改得动")
    bd.set_run_font(r, bd.HEI, bd.HEI, 8, color=bd.LIGHT)

    # ---------------------------------------------------------- 页眉页脚
    sec = doc.sections[0]
    hdr = sec.header.paragraphs[0]
    try:
        doc.styles["Header"].paragraph_format.tab_stops.clear_all()
    except KeyError:
        pass
    hdr.paragraph_format.tab_stops.clear_all()
    hdr.paragraph_format.tab_stops.add_tab_stop(Cm(bd.USABLE), WD_TAB_ALIGNMENT.RIGHT)
    r = hdr.add_run("Nexus 中枢 · 功能清单")
    bd.set_run_font(r, bd.HEI, bd.HEI, 8.5, color=bd.LIGHT)
    r = hdr.add_run("\tv0.2 · 待批注")
    bd.set_run_font(r, bd.HEI, bd.HEI, 8.5, color=bd.LIGHT)
    bd.para_border(hdr, "bottom", "E5EAF2", 6, 2)

    ftr = sec.footer.paragraphs[0]
    ftr.paragraph_format.alignment = WD_ALIGN_PARAGRAPH.CENTER
    r = ftr.add_run("—  ")
    bd.set_run_font(r, bd.LATIN, bd.SONG, 9, color=bd.GRAY)
    bd.add_field(ftr, "PAGE")
    r = ftr.add_run("  —")
    bd.set_run_font(r, bd.LATIN, bd.SONG, 9, color=bd.GRAY)

    doc.core_properties.title = "Nexus 中枢 · 功能清单 v0.2"
    doc.core_properties.subject = "可批注的功能需求清单"
    doc.core_properties.author = "Nexus 项目组"

    doc.save(OUT)
    print("saved", OUT, os.path.getsize(OUT), "features:", TOTAL)


if __name__ == "__main__":
    build()
