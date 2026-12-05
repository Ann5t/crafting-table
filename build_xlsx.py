# -*- coding: utf-8 -*-
"""生成可勾选、可筛选的 Excel 版功能清单（与 DOCX 同源）。"""
import os

from openpyxl import Workbook
from openpyxl.styles import Alignment, Border, Font, PatternFill, Side
from openpyxl.utils import get_column_letter
from openpyxl.worksheet.datavalidation import DataValidation

from features import MODULES, FEATURES, M0, stats

BASE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(BASE, "PRD-功能清单-v0.2.xlsx")

INK = "1F2937"
NAVY = "17365D"
HEAD_FILL = PatternFill("solid", fgColor="1F4E79")
BAND_FILL = PatternFill("solid", fgColor="F7F9FC")
NOTE_FILL = PatternFill("solid", fgColor="FFF7E0")
THIN = Side(style="thin", color="D5DCE8")
BORDER = Border(left=THIN, right=THIN, top=THIN, bottom=THIN)

STAGE = {"P0": "M1 必做", "P1": "M2", "P2": "M3 / 可选"}
MOD_TITLE = {m["key"]: f"{m['key']} · {m['title']}" for m in MODULES}


def sheet_main(wb):
    ws = wb.active
    ws.title = "功能清单"

    headers = ["编号", "模块", "功能", "能做到什么程度", "优先级", "建议阶段", "状态", "你的批注"]
    widths = [9, 20, 16, 60, 11, 12, 9, 32]

    for i, (h, w) in enumerate(zip(headers, widths), start=1):
        c = ws.cell(row=1, column=i, value=h)
        c.font = Font(name="微软雅黑", size=10, bold=True, color="FFFFFF")
        c.fill = HEAD_FILL
        c.alignment = Alignment(horizontal="center", vertical="center")
        c.border = BORDER
        ws.column_dimensions[get_column_letter(i)].width = w
    ws.row_dimensions[1].height = 26

    for r, (fid, name, desc, prio) in enumerate(FEATURES, start=2):
        vals = [fid, MOD_TITLE[fid[0]], name, desc, prio, STAGE[prio], "待定", ""]
        for cidx, v in enumerate(vals, start=1):
            c = ws.cell(row=r, column=cidx, value=v)
            c.border = BORDER
            c.font = Font(name="微软雅黑" if cidx in (1, 3, 5) else "宋体", size=9.5,
                          bold=(cidx == 5), color=INK)
            c.alignment = Alignment(
                horizontal="center" if cidx in (1, 5, 6, 7) else "left",
                vertical="center", wrap_text=(cidx in (4, 8)))
            if cidx == 8:
                c.fill = NOTE_FILL
            elif (ord(fid[0]) - ord("A")) % 2 == 1:
                c.fill = BAND_FILL
        ws.row_dimensions[r].height = 30

    last = len(FEATURES) + 1
    ws.freeze_panes = "A2"
    ws.auto_filter.ref = f"A1:H{last}"

    dv = DataValidation(type="list", formula1='"要,不要,待定,新增"', allow_blank=True,
                        showDropDown=False)
    dv.error = "请从下拉框选择：要 / 不要 / 待定 / 新增"
    dv.prompt = "这一条要不要做？"
    ws.add_data_validation(dv)
    dv.add(f"G2:G{last + 20}")

    ws.sheet_view.showGridLines = False
    return ws


def sheet_help(wb):
    ws = wb.create_sheet("怎么用")
    ws.sheet_view.showGridLines = False
    ws.column_dimensions["A"].width = 3
    ws.column_dimensions["B"].width = 96

    lines = [
        ("PRD 功能清单 · v0.2", 18, True, NAVY, 12),
        ("共 {} 项功能，其中 P0 {} 项。".format(len(FEATURES), sum(1 for f in FEATURES if f[3] == "P0")),
         10.5, False, "6B7280", 6),
        ("", 10, False, INK, 2),
        ("怎么批：", 11, True, NAVY, 6),
        ("1. 「状态」列是下拉框：要 / 不要 / 待定 / 新增。默认全是「待定」。", 10.5, False, INK, 4),
        ("2. 想改功能描述，直接改「能做到什么程度」那列，改完我会看 diff。", 10.5, False, INK, 4),
        ("3. 要加新功能：在表尾加一行，编号留空或写「新增-1」，说明写清楚，我会重排编号。", 10.5, False, INK, 4),
        ("4. 表头有筛选：可以只看 P0，或只看某个模块。", 10.5, False, INK, 4),
        ("", 10, False, INK, 2),
        ("优先级怎么理解：", 11, True, NAVY, 6),
        ("P0 = 不做就没有这个产品；P1 = 第二阶段补齐；P2 = 以后再说，不影响主线。", 10.5, False, INK, 10),
        ("如果只做 12 条（第一个月的最小闭环）：", 11, True, NAVY, 6),
        ("、".join(M0), 10.5, False, "334155", 10),
        ("三个待定问题（表里没写，但会影响架构）：", 11, True, NAVY, 6),
        ("Q1 记忆按项目分还是全局一份？——建议：全局偏好一份 + 每项目一份。", 10.5, False, INK, 4),
        ("Q2 手机先用网页还是先接 IM？——建议：先网页，IM 等确认天天用再上。", 10.5, False, INK, 4),
        ("Q3 云端那台除了值班，要不要也干活？——建议：只值班 + 轻任务，重活留给本地。", 10.5, False, INK, 4),
    ]
    r = 1
    for text, size, bold, color, gap in lines:
        c = ws.cell(row=r, column=2, value=text)
        c.font = Font(name="微软雅黑", size=size, bold=bold, color=color)
        c.alignment = Alignment(vertical="center", wrap_text=True)
        ws.row_dimensions[r].height = gap + (size * 1.4)
        r += 1


def main():
    wb = Workbook()
    sheet_main(wb)
    sheet_help(wb)
    wb.save(OUT)
    print("saved", OUT, os.path.getsize(OUT))


if __name__ == "__main__":
    main()
