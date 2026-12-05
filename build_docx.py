# -*- coding: utf-8 -*-
"""把 md/ 下的 Markdown 合稿并渲染为排版良好的 DOCX。"""
import os
import re
import glob

from docx import Document
from docx.enum.section import WD_SECTION
from docx.enum.table import WD_TABLE_ALIGNMENT
from docx.enum.text import WD_ALIGN_PARAGRAPH, WD_LINE_SPACING, WD_TAB_ALIGNMENT
from docx.oxml import OxmlElement
from docx.oxml.ns import qn
from docx.shared import Cm, Pt, RGBColor, Emu

BASE = os.path.dirname(os.path.abspath(__file__))
MD_DIR = os.path.join(BASE, "md")
OUT_MD = os.path.join(BASE, "需求文档-分布式Agent网络-v0.1.md")
OUT_DOCX = os.path.join(BASE, "需求文档-分布式Agent网络-v0.1.docx")

HEI = "微软雅黑"
SONG = "宋体"
LATIN = "Segoe UI"
MONO = "Consolas"

NAVY = RGBColor(0x17, 0x36, 0x5D)
BLUE2 = RGBColor(0x1F, 0x4E, 0x79)
DARK = RGBColor(0x1F, 0x29, 0x37)
GRAY = RGBColor(0x6B, 0x72, 0x80)
LIGHT = RGBColor(0x94, 0x9C, 0xA8)
CODE_INK = RGBColor(0x24, 0x29, 0x2F)

USABLE = 16.6  # cm


# ------------------------------------------------------------------ 工具
def set_run_font(run, latin=LATIN, ea=SONG, size=10.5, bold=None, color=None):
    run.font.name = latin
    run.font.size = Pt(size)
    rPr = run._element.get_or_add_rPr()
    rFonts = rPr.find(qn("w:rFonts"))
    if rFonts is None:
        rFonts = OxmlElement("w:rFonts")
        rPr.append(rFonts)
    rFonts.set(qn("w:ascii"), latin)
    rFonts.set(qn("w:hAnsi"), latin)
    rFonts.set(qn("w:eastAsia"), ea)
    rFonts.set(qn("w:cs"), latin)
    if bold is not None:
        run.font.bold = bold
    if color is not None:
        run.font.color.rgb = color


def set_style_font(style, latin, ea, size, bold=None, color=None):
    style.font.name = latin
    style.font.size = Pt(size)
    if bold is not None:
        style.font.bold = bold
    if color is not None:
        style.font.color.rgb = color
    rPr = style.element.get_or_add_rPr()
    rFonts = rPr.find(qn("w:rFonts"))
    if rFonts is None:
        rFonts = OxmlElement("w:rFonts")
        rPr.append(rFonts)
    for attr in ("w:ascii", "w:hAnsi", "w:cs"):
        rFonts.set(qn(attr), latin)
    rFonts.set(qn("w:eastAsia"), ea)


def shade(el_pr, color):
    shd = OxmlElement("w:shd")
    shd.set(qn("w:val"), "clear")
    shd.set(qn("w:color"), "auto")
    shd.set(qn("w:fill"), color)
    el_pr.append(shd)


def para_border(paragraph, edge="bottom", color="D5DCE8", sz=8, space=4):
    pPr = paragraph._p.get_or_add_pPr()
    pBdr = pPr.find(qn("w:pBdr"))
    if pBdr is None:
        pBdr = OxmlElement("w:pBdr")
        pPr.append(pBdr)
    el = OxmlElement(f"w:{edge}")
    el.set(qn("w:val"), "single")
    el.set(qn("w:sz"), str(sz))
    el.set(qn("w:space"), str(space))
    el.set(qn("w:color"), color)
    pBdr.append(el)


def add_field(paragraph, instr):
    run = paragraph.add_run()
    fld = OxmlElement("w:fldChar")
    fld.set(qn("w:fldCharType"), "begin")
    it = OxmlElement("w:instrText")
    it.set(qn("xml:space"), "preserve")
    it.text = f" {instr} "
    end = OxmlElement("w:fldChar")
    end.set(qn("w:fldCharType"), "end")
    run._r.append(fld)
    run._r.append(it)
    run._r.append(end)
    set_run_font(run, LATIN, SONG, 9, color=GRAY)


INLINE = re.compile(r"(\*\*.+?\*\*|`[^`]+`)")


def add_inline(paragraph, text, size=10.5, color=DARK, ea=SONG, latin=LATIN, bold=False):
    for token in INLINE.split(text):
        if not token:
            continue
        if token.startswith("**") and token.endswith("**") and len(token) > 4:
            r = paragraph.add_run(token[2:-2])
            set_run_font(r, latin, ea, size, bold=True, color=color)
        elif token.startswith("`") and token.endswith("`") and len(token) > 2:
            r = paragraph.add_run(token[1:-1])
            set_run_font(r, MONO, MONO, size - 0.8, bold=bold, color=RGBColor(0xB8, 0x36, 0x4B))
            rPr = r._element.get_or_add_rPr()
            shade(rPr, "F1F3F5")
        else:
            r = paragraph.add_run(token)
            set_run_font(r, latin, ea, size, bold=bold, color=color)


# ------------------------------------------------------------------ 解析
def read_markdown():
    files = sorted(glob.glob(os.path.join(MD_DIR, "*.md")))
    parts = []
    for f in files:
        with open(f, encoding="utf-8") as fh:
            parts.append(fh.read().strip())
    text = "\n\n".join(parts)
    with open(OUT_MD, "w", encoding="utf-8") as fh:
        fh.write(text + "\n")
    return text


def parse(text):
    blocks = []
    lines = text.split("\n")
    i = 0
    while i < len(lines):
        line = lines[i]
        s = line.strip()
        if not s:
            i += 1
            continue
        if s.startswith("```"):
            i += 1
            buf = []
            while i < len(lines) and not lines[i].strip().startswith("```"):
                buf.append(lines[i])
                i += 1
            i += 1
            blocks.append(("code", "\n".join(buf)))
            continue
        if s.startswith("|"):
            rows = []
            while i < len(lines) and lines[i].strip().startswith("|"):
                rows.append(lines[i].strip())
                i += 1
            header = [c.strip() for c in rows[0].strip("|").split("|")]
            body = []
            for r in rows[1:]:
                cells = [c.strip() for c in r.strip("|").split("|")]
                if all(re.fullmatch(r":?-{2,}:?", c or "--") for c in cells):
                    continue
                body.append(cells)
            blocks.append(("table", (header, body)))
            continue
        m = re.match(r"^(#{1,4})\s+(.*)$", s)
        if m:
            blocks.append((f"h{len(m.group(1))}", m.group(2).strip()))
            i += 1
            continue
        if s.startswith("!["):
            m = re.match(r"!\[(.*?)\]\((.*?)\)", s)
            if m:
                blocks.append(("image", (m.group(1), m.group(2))))
                i += 1
                continue
        if s.startswith(">"):
            buf = []
            while i < len(lines) and lines[i].strip().startswith(">"):
                buf.append(lines[i].strip().lstrip(">").strip())
                i += 1
            blocks.append(("quote", " ".join(buf)))
            continue
        if s.startswith("- ") or s.startswith("* "):
            blocks.append(("bullet", s[2:].strip()))
            i += 1
            continue
        m = re.match(r"^(\d+)\.\s+(.*)$", s)
        if m:
            blocks.append(("numbered", (m.group(1), m.group(2).strip())))
            i += 1
            continue
        buf = [s]
        i += 1
        while i < len(lines) and lines[i].strip() and not re.match(
            r"^(#{1,4}\s|\||```|>\s|!\[|-\s|\*\s|\d+\.\s)", lines[i].strip()
        ):
            buf.append(lines[i].strip())
            i += 1
        blocks.append(("p", " ".join(buf)))
    return blocks


# ------------------------------------------------------------------ 组件
def add_paragraph(doc, text, size=10.5, color=DARK, ea=SONG, space_after=5,
                  line=1.45, align=WD_ALIGN_PARAGRAPH.LEFT, indent=0.0, hanging=0.0):
    p = doc.add_paragraph()
    pf = p.paragraph_format
    pf.space_before = Pt(0)
    pf.space_after = Pt(space_after)
    pf.line_spacing = line
    pf.alignment = align
    if indent:
        pf.left_indent = Cm(indent)
    if hanging:
        pf.first_line_indent = Cm(-hanging)
    add_inline(p, text, size=size, color=color, ea=ea)
    return p


def add_heading(doc, level, text):
    p = doc.add_paragraph(style=f"Heading {level}")
    pf = p.paragraph_format
    pf.keep_with_next = True
    if level == 1:
        pf.space_before = Pt(20)
        pf.space_after = Pt(10)
        para_border(p, "bottom", "C9D4E4", 8, 6)
        for r in [p.add_run(text)]:
            set_run_font(r, HEI, HEI, 17, bold=True, color=NAVY)
    elif level == 2:
        pf.space_before = Pt(15)
        pf.space_after = Pt(7)
        for r in [p.add_run(text)]:
            set_run_font(r, HEI, HEI, 13, bold=True, color=BLUE2)
    else:
        pf.space_before = Pt(11)
        pf.space_after = Pt(5)
        for r in [p.add_run(text)]:
            set_run_font(r, HEI, HEI, 11.5, bold=True, color=RGBColor(0x33, 0x3D, 0x4B))
    return p


def add_caption(doc, text, kind="table"):
    p = doc.add_paragraph()
    pf = p.paragraph_format
    pf.alignment = WD_ALIGN_PARAGRAPH.CENTER
    pf.space_before = Pt(10 if kind == "table" else 4)
    pf.space_after = Pt(4 if kind == "table" else 10)
    pf.keep_with_next = kind == "table"
    pf.line_spacing = 1.15
    r = p.add_run(text)
    set_run_font(r, HEI, HEI, 8.5, bold=(kind == "table"),
                 color=RGBColor(0x47, 0x55, 0x69) if kind == "table" else GRAY)
    return p


def add_table(doc, header, body, widths_cm=None, focus_col=None, focus_fill="FFF7E0",
              body_size=8.8, align_cols=None, tight=False):
    ncol = len(header)
    table = doc.add_table(rows=1, cols=ncol)
    table.alignment = WD_TABLE_ALIGNMENT.CENTER
    table.autofit = False
    tblPr = table._tbl.tblPr

    borders = OxmlElement("w:tblBorders")
    for edge in ("top", "left", "bottom", "right", "insideH", "insideV"):
        el = OxmlElement(f"w:{edge}")
        el.set(qn("w:val"), "single")
        el.set(qn("w:sz"), "4")
        el.set(qn("w:space"), "0")
        el.set(qn("w:color"), "CBD5E1")
        borders.append(el)
    tblPr.append(borders)

    mar = OxmlElement("w:tblCellMar")
    pad = (26, 70, 26, 70) if tight else (52, 90, 52, 90)
    for side, w in (("top", pad[0]), ("left", pad[1]), ("bottom", pad[2]), ("right", pad[3])):
        el = OxmlElement(f"w:{side}")
        el.set(qn("w:w"), str(w))
        el.set(qn("w:type"), "dxa")
        mar.append(el)
    tblPr.append(mar)

    # 列宽：按内容权重计算
    def cjk_len(s):
        return sum(2 if ord(c) > 127 else 1 for c in s)

    weights = []
    for i in range(ncol):
        w = max([cjk_len(header[i])] + [cjk_len(r[i]) if i < len(r) else 0 for r in body])
        weights.append(min(max(w, 6), 46))
    if widths_cm:
        widths = [float(w) for w in widths_cm]
        scale = USABLE / sum(widths)
        widths = [w * scale for w in widths]
    else:
        total = sum(weights)
        widths = [max(2.0, USABLE * w / total) for w in weights]
        scale = USABLE / sum(widths)
        widths = [w * scale for w in widths]

    def style_cell(cell, text, bold=False, fill=None, size=8.8, align=None):
        cell.width = Cm(widths[cell_idx[0]])
        p = cell.paragraphs[0]
        pf = p.paragraph_format
        pf.space_before = Pt(0.4 if tight else 1)
        pf.space_after = Pt(0.4 if tight else 1)
        pf.line_spacing = 1.02 if tight else 1.15
        if align is not None:
            pf.alignment = align
        add_inline(p, text, size=size, bold=bold,
                   color=NAVY if bold else DARK,
                   ea=HEI if bold else SONG)
        if fill:
            shade(cell._tc.get_or_add_tcPr(), fill)
        tcPr = cell._tc.get_or_add_tcPr()
        va = OxmlElement("w:vAlign")
        va.set(qn("w:val"), "center")
        tcPr.append(va)

    cell_idx = [0]
    hdr = table.rows[0]
    trPr = hdr._tr.get_or_add_trPr()
    th = OxmlElement("w:tblHeader")
    trPr.append(th)
    for i, text in enumerate(header):
        cell_idx[0] = i
        style_cell(hdr.cells[i], text, bold=True, fill="EAF1FB")

    for row in body:
        r = table.add_row()
        trPr = r._tr.get_or_add_trPr()
        cs = OxmlElement("w:cantSplit")
        trPr.append(cs)
        for i in range(ncol):
            cell_idx[0] = i
            fill = focus_fill if (focus_col is not None and i == focus_col) else None
            align = WD_ALIGN_PARAGRAPH.CENTER if (align_cols and i in align_cols) else None
            style_cell(r.cells[i], row[i] if i < len(row) else "", fill=fill, size=body_size,
                       align=align)

    for i, col in enumerate(table.columns):
        col.width = Cm(widths[i])

    # 小表尽量不跨页：给除最后一段外的所有段落加 keepNext
    if len(table.rows) <= 16:
        for ri, row in enumerate(table.rows):
            if ri == len(table.rows) - 1:
                continue
            for cell in row.cells:
                for p in cell.paragraphs:
                    p.paragraph_format.keep_with_next = True
    return table


def add_code(doc, code):
    p = doc.add_paragraph()
    pf = p.paragraph_format
    pf.space_before = Pt(6)
    pf.space_after = Pt(8)
    pf.line_spacing = 1.05
    pf.left_indent = Cm(0.25)
    pf.right_indent = Cm(0.25)
    pf.keep_together = True
    pPr = p._p.get_or_add_pPr()
    shade(pPr, "F7F9FC")
    for edge in ("top", "left", "bottom", "right"):
        el = OxmlElement(f"w:{edge}")
        pBdr = pPr.find(qn("w:pBdr"))
        if pBdr is None:
            pBdr = OxmlElement("w:pBdr")
            pPr.append(pBdr)
        e = OxmlElement(f"w:{edge}")
        e.set(qn("w:val"), "single")
        e.set(qn("w:sz"), "4")
        e.set(qn("w:space"), "4")
        e.set(qn("w:color"), "E2E8F0")
        pBdr.append(e)
    lines = code.split("\n")
    for i, line in enumerate(lines):
        r = p.add_run(line)
        set_run_font(r, MONO, MONO, 8.5, color=CODE_INK)
        if i < len(lines) - 1:
            r.add_break()


def add_quote(doc, text):
    p = doc.add_paragraph()
    pf = p.paragraph_format
    pf.space_before = Pt(6)
    pf.space_after = Pt(8)
    pf.left_indent = Cm(0.3)
    pf.line_spacing = 1.4
    pPr = p._p.get_or_add_pPr()
    shade(pPr, "F5F8FD")
    pBdr = OxmlElement("w:pBdr")
    e = OxmlElement("w:left")
    e.set(qn("w:val"), "single")
    e.set(qn("w:sz"), "18")
    e.set(qn("w:space"), "8")
    e.set(qn("w:color"), "1D4ED8")
    pBdr.append(e)
    pPr.append(pBdr)
    add_inline(p, text, size=9.8, color=RGBColor(0x33, 0x41, 0x55), ea=SONG)


def add_image(doc, alt, path, caption_prefix):
    full = os.path.join(BASE, path)
    p = doc.add_paragraph()
    pf = p.paragraph_format
    pf.alignment = WD_ALIGN_PARAGRAPH.CENTER
    pf.space_before = Pt(8)
    pf.space_after = Pt(2)
    pf.keep_with_next = True
    run = p.add_run()
    run.add_picture(full, width=Cm(USABLE))
    cap = doc.add_paragraph()
    cap.paragraph_format.alignment = WD_ALIGN_PARAGRAPH.CENTER
    cap.paragraph_format.space_before = Pt(2)
    cap.paragraph_format.space_after = Pt(12)
    r = cap.add_run(alt)
    set_run_font(r, HEI, HEI, 8.5, color=GRAY)


# ------------------------------------------------------------------ 文档
def build():
    text = read_markdown()
    blocks = parse(text)

    doc = Document()
    sec = doc.sections[0]
    sec.page_width = Cm(21)
    sec.page_height = Cm(29.7)
    sec.top_margin = Cm(2.4)
    sec.bottom_margin = Cm(2.2)
    sec.left_margin = Cm(2.2)
    sec.right_margin = Cm(2.2)
    sec.header_distance = Cm(1.3)
    sec.footer_distance = Cm(1.2)
    sec.different_first_page_header_footer = True

    normal = doc.styles["Normal"]
    set_style_font(normal, LATIN, SONG, 10.5, color=DARK)
    normal.paragraph_format.line_spacing = 1.45
    normal.paragraph_format.space_after = Pt(5)

    for name, conf in (("Heading 1", (HEI, HEI, 17, True, NAVY)),
                       ("Heading 2", (HEI, HEI, 13, True, BLUE2)),
                       ("Heading 3", (HEI, HEI, 11.5, True, RGBColor(0x33, 0x3D, 0x4B)))):
        st = doc.styles[name]
        set_style_font(st, conf[0], conf[1], conf[2], bold=conf[3], color=conf[4])
        st.paragraph_format.line_spacing = 1.2

    # ---------------- 封面
    for _ in range(3):
        doc.add_paragraph()
    p = doc.add_paragraph()
    p.paragraph_format.space_after = Pt(2)
    r = p.add_run("P R O D U C T   R E Q U I R E M E N T S   D O C U M E N T")
    set_run_font(r, HEI, HEI, 8.5, bold=True, color=LIGHT)

    p = doc.add_paragraph()
    p.paragraph_format.space_before = Pt(10)
    p.paragraph_format.space_after = Pt(4)
    r = p.add_run("Nexus（中枢）")
    set_run_font(r, HEI, HEI, 34, bold=True, color=NAVY)

    p = doc.add_paragraph()
    p.paragraph_format.space_after = Pt(18)
    r = p.add_run("分 布 式 A g e n t 网 络")
    set_run_font(r, HEI, HEI, 17, bold=False, color=BLUE2)

    p = doc.add_paragraph()
    para_border(p, "bottom", "1D4ED8", 12, 2)
    p.paragraph_format.space_after = Pt(26)

    p = doc.add_paragraph()
    p.paragraph_format.space_after = Pt(36)
    add_inline(
        p,
        "一台有公网 IP 的服务器承载唯一的主 Agent；异构设备安装节点后主动接入，"
        "形成一个只有一个对话入口的分布式执行网络——主 Agent 负责思考与编排，"
        "节点负责执行只有它能做的事。",
        size=10.5, color=RGBColor(0x47, 0x55, 0x69))

    meta = [
        ("项目代号", "Nexus / 中枢"),
        ("文档版本", "v0.1（草案）"),
        ("文档状态", "待评审"),
        ("更新日期", "2026-12-05"),
        ("适用范围", "个人与小团队的自有设备网络，单租户"),
    ]
    t = doc.add_table(rows=0, cols=2)
    t.autofit = False
    tblPr = t._tbl.tblPr
    nb = OxmlElement("w:tblBorders")
    for edge in ("top", "left", "bottom", "right", "insideH", "insideV"):
        el = OxmlElement(f"w:{edge}")
        el.set(qn("w:val"), "nil")
        nb.append(el)
    tblPr.append(nb)
    for k, v in meta:
        row = t.add_row()
        row.cells[0].width = Cm(3.4)
        row.cells[1].width = Cm(12.4)
        p0 = row.cells[0].paragraphs[0]
        p0.paragraph_format.space_after = Pt(4)
        r0 = p0.add_run(k)
        set_run_font(r0, HEI, HEI, 9.5, color=GRAY)
        p1 = row.cells[1].paragraphs[0]
        p1.paragraph_format.space_after = Pt(4)
        r1 = p1.add_run(v)
        set_run_font(r1, LATIN, SONG, 9.5, color=DARK)
    t.columns[0].width = Cm(3.4)
    t.columns[1].width = Cm(12.4)

    for _ in range(2):
        doc.add_paragraph()
    p = doc.add_paragraph()
    para_border(p, "top", "D5DCE8", 6, 1)
    p.paragraph_format.space_before = Pt(6)
    r = p.add_run("内 部 资 料   ·   请 勿 外 传")
    set_run_font(r, HEI, HEI, 8, color=LIGHT)

    doc.add_page_break()

    # ---------------- 目录
    p = doc.add_paragraph()
    p.paragraph_format.space_before = Pt(6)
    p.paragraph_format.space_after = Pt(16)
    r = p.add_run("目　录")
    set_run_font(r, HEI, HEI, 20, bold=True, color=NAVY)

    for b in blocks:
        if b[0] == "h2":
            p = doc.add_paragraph()
            p.paragraph_format.space_before = Pt(7)
            p.paragraph_format.space_after = Pt(1)
            p.paragraph_format.line_spacing = 1.2
            r = p.add_run(b[1])
            set_run_font(r, HEI, HEI, 10.5, bold=True, color=DARK)
        elif b[0] == "h3":
            p = doc.add_paragraph()
            p.paragraph_format.left_indent = Cm(0.8)
            p.paragraph_format.space_after = Pt(0)
            p.paragraph_format.line_spacing = 1.2
            r = p.add_run(b[1])
            set_run_font(r, LATIN, SONG, 9.5, color=RGBColor(0x4B, 0x55, 0x63))

    doc.add_page_break()

    # ---------------- 正文
    tbl_no = 0
    img_no = 0
    first_h1 = True
    for idx, b in enumerate(blocks):
        kind = b[0]
        if kind == "h2":
            p = add_heading(doc, 1, b[1])
            if first_h1:
                first_h1 = False
            else:
                p.paragraph_format.page_break_before = True
                p.paragraph_format.space_before = Pt(6)
        elif kind == "h3":
            add_heading(doc, 2, b[1])
        elif kind == "h4":
            add_heading(doc, 3, b[1])
        elif kind == "p":
            txt = b[1]
            nxt = blocks[idx + 1][0] if idx + 1 < len(blocks) else None
            if nxt == "table" and txt.startswith("**表") and txt.endswith("**"):
                tbl_no += 1
                body = txt[2:-2].strip()
                m = re.match(r"^表\s*[0-9\-–.]*\s*[\u3000 ]*(.*)$", body)
                title = (m.group(1) if m else body).strip()
                add_caption(doc, f"表 {tbl_no}\u3000{title}", "table")
                continue
            if txt.startswith("**") and txt.endswith("**") and txt.count("**") == 2:
                p = add_paragraph(doc, txt, size=10.5, color=DARK)
            else:
                p = add_paragraph(doc, txt)
            if nxt == "code":
                p.paragraph_format.keep_with_next = True
        elif kind == "table":
            add_table(doc, b[1][0], b[1][1])
            sp = doc.add_paragraph()
            sp.paragraph_format.space_after = Pt(2)
            sp.paragraph_format.line_spacing = 0.6
        elif kind == "code":
            add_code(doc, b[1])
        elif kind == "quote":
            add_quote(doc, b[1])
        elif kind == "image":
            img_no += 1
            m = re.match(r"^图\s*[0-9\-–.]*\s*[\u3000 ]*(.*)$", b[1][0])
            alt = f"图 {img_no}\u3000{(m.group(1) if m else b[1][0]).strip()}"
            add_image(doc, alt, b[1][1], "图")
        elif kind == "bullet":
            p = doc.add_paragraph()
            pf = p.paragraph_format
            pf.left_indent = Cm(0.85)
            pf.first_line_indent = Cm(-0.45)
            pf.space_after = Pt(3)
            pf.line_spacing = 1.4
            r = p.add_run("•  ")
            set_run_font(r, LATIN, SONG, 9.5, color=BLUE2)
            add_inline(p, b[1], size=10.5)
        elif kind == "numbered":
            num, txt = b[1]
            p = doc.add_paragraph()
            pf = p.paragraph_format
            pf.left_indent = Cm(0.85)
            pf.first_line_indent = Cm(-0.55)
            pf.space_after = Pt(3)
            pf.line_spacing = 1.4
            r = p.add_run(f"{num}.  ")
            set_run_font(r, LATIN, SONG, 10.5, bold=True, color=BLUE2)
            add_inline(p, txt, size=10.5)

    # ---------------- 页眉页脚
    hdr = sec.header.paragraphs[0]
    try:
        doc.styles["Header"].paragraph_format.tab_stops.clear_all()
    except KeyError:
        pass
    hdr.paragraph_format.tab_stops.clear_all()
    hdr.paragraph_format.tab_stops.add_tab_stop(Cm(USABLE), WD_TAB_ALIGNMENT.RIGHT)
    r = hdr.add_run("Nexus 分布式 Agent 网络")
    set_run_font(r, HEI, HEI, 8.5, color=LIGHT)
    r = hdr.add_run("\t产品需求文档 v0.1")
    set_run_font(r, HEI, HEI, 8.5, color=LIGHT)
    para_border(hdr, "bottom", "E5EAF2", 6, 2)

    ftr = sec.footer.paragraphs[0]
    ftr.paragraph_format.alignment = WD_ALIGN_PARAGRAPH.CENTER
    r = ftr.add_run("—  ")
    set_run_font(r, LATIN, SONG, 9, color=GRAY)
    add_field(ftr, "PAGE")
    r = ftr.add_run("  —")
    set_run_font(r, LATIN, SONG, 9, color=GRAY)

    doc.core_properties.title = "Nexus（中枢）分布式 Agent 网络 · 产品需求文档"
    doc.core_properties.subject = "分布式 Agent 网络的需求、架构与安全设计"
    doc.core_properties.author = "Nexus 项目组"
    doc.core_properties.keywords = "Agent, 分布式, 远程执行, 需求文档"

    doc.save(OUT_DOCX)
    print("saved", OUT_DOCX, os.path.getsize(OUT_DOCX))


if __name__ == "__main__":
    build()
