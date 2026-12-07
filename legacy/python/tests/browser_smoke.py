"""Two independent browser sessions against the temporary center from smoke.py."""
import argparse
from pathlib import Path
from zipfile import ZipFile

from playwright.sync_api import expect, sync_playwright


def run(args):
    errors = []
    key = args.key_file.read_text().strip()
    title = "手机提交的两页 PDF"
    if args.screens:
        args.screens.mkdir(parents=True,exist_ok=True)

    def session(browser, width, height):
        context = browser.new_context(viewport={"width":width,"height":height}, locale="zh-CN",
                                      is_mobile=width < 500,has_touch=width < 500)
        page = context.new_page()
        page.on("pageerror", lambda error: errors.append(str(error)))
        page.goto(args.url,wait_until="networkidle")
        page.get_by_label("管理凭据").fill(key)
        page.get_by_role("button",name="连接",exact=True).click()
        expect(page.locator("#workspace")).to_be_visible()
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
        return context, page

    with sync_playwright() as pw:
        browser = pw.chromium.launch(executable_path=str(args.browser_exe) if args.browser_exe else None,headless=True)
        phone, page = session(browser,390,844)
        page.get_by_role("button",name="AI 连接",exact=True).click()
        page.get_by_label("DeepSeek 模型 ID").fill("browser-selected-model")
        page.get_by_role("button",name="保存",exact=True).click()
        expect(page.get_by_role("dialog")).to_be_hidden()
        page.locator("#provider").select_option("minimax")
        page.get_by_label("本次模型 ID").fill("browser-single-turn-model")
        page.get_by_role("textbox",name="任务说明").fill("核对本次模型")
        page.get_by_role("button",name="发送",exact=True).click()
        expect(page.get_by_text("回执：核对本次模型",exact=True)).to_be_visible(timeout=20000)
        expect(page.locator("#timeline .metadata").first).to_contain_text("browser-single-turn-model")
        expect(page.locator("#provider")).to_have_value("")
        expect(page.get_by_label("本次模型 ID")).to_be_hidden()
        page.get_by_role("button",name="＋ 新对话").click()
        page.locator("#file").set_input_files(args.fixture)
        page.get_by_role("textbox",name="任务说明").fill(title)
        if args.screens:
            page.screenshot(path=args.screens/"phone.png")
        with page.expect_response(lambda r: r.url.endswith("/api/jobs") and r.request.method == "POST") as accepted:
            page.get_by_role("button",name="发送",exact=True).click()
        assert accepted.value.status == 201
        phone.close()
        args.closed_flag.touch()

        desktop, page = session(browser,1360,860)
        page.get_by_role("button",name=title,exact=True).click()
        expect(page.get_by_text("已生成 2 张 PNG。",exact=True)).to_be_visible(timeout=20000)
        page.get_by_label("选择预览页").select_option("2")
        page.get_by_role("button",name="查看图片").click()
        expect(page.get_by_role("img",name="第 2 页")).to_be_visible()
        page.wait_for_function("document.querySelector('.preview').naturalWidth === 440")
        with page.expect_download() as downloaded:
            page.get_by_role("button",name="下载全部 PNG").click()
        with ZipFile(downloaded.value.path()) as archive:
            assert archive.namelist() == ["page-0001.png","page-0002.png"]
        assert downloaded.value.suggested_filename.endswith("-PNG.zip")
        if args.screens:
            page.screenshot(path=args.screens/"desktop.png")
        page.get_by_role("button",name="AI 连接",exact=True).click()
        expect(page.get_by_label("DeepSeek 模型 ID")).to_have_value("browser-selected-model")
        page.get_by_role("button",name="关闭",exact=True).click()
        mobile, phone_page = session(browser,390,844)
        name = "浏览器共享资料验收"
        phone_page.get_by_role("button",name="新建项目").click()
        phone_page.get_by_label("名称",exact=True).fill(name)
        phone_page.get_by_role("dialog").get_by_role("button",name="保存").click()
        phone_page.get_by_role("button",name="资料",exact=True).click()
        phone_page.locator("#upload-material").set_input_files(
            {"name":"指标.md","mimeType":"text/markdown","buffer":"目标焦距 112 mm。".encode()})
        expect(phone_page.locator("#material-list")).to_contain_text("指标.md")
        expect(page.locator("#project option").filter(has_text=name)).to_have_count(1,timeout=10000)
        page.get_by_label("当前项目").select_option(label=name)
        page.get_by_role("textbox",name="任务说明").fill("查阅项目指标")
        page.get_by_role("button",name="发送",exact=True).click()
        expect(page.get_by_text("目标焦距 112 mm。",exact=True)).to_be_visible(timeout=20000)
        expect(page.locator("#timeline").get_by_role("button",name="指标.md")).to_be_visible()
        phone_page.get_by_role("button",name="让 AI 整理").click()
        expect(phone_page.locator("#manage-materials")).to_be_checked()
        phone_page.get_by_role("textbox",name="任务说明").fill("把项目指标整理成笔记")
        phone_page.get_by_role("button",name="发送",exact=True).click()
        expect(phone_page.get_by_text("已写入核对笔记。",exact=True)).to_be_visible(timeout=20000)
        page.get_by_role("button",name="资料",exact=True).click()
        note_row=page.locator(".material-row").filter(has_text="核对笔记.md")
        expect(note_row).to_be_visible(timeout=10000)
        with page.expect_download() as note_download:
            note_row.get_by_role("button",name="下载").click()
        assert "112 mm" in Path(note_download.value.path()).read_text(encoding="utf-8")
        if args.screens:
            page.screenshot(path=args.screens/"project-desktop.png")
            phone_page.get_by_role("button",name="资料",exact=True).click()
            phone_page.screenshot(path=args.screens/"project-mobile.png")
        note_row.get_by_role("button",name="移到回收站").click()
        expect(note_row).to_have_count(0)
        page.get_by_role("button",name="回收站",exact=True).click()
        note_row.get_by_role("button",name="恢复").click()
        page.get_by_role("button",name="返回资料",exact=True).click()
        expect(note_row).to_be_visible()
        page.get_by_label("允许项目 AI 整理资料").uncheck()
        phone_page.get_by_role("button",name="资料",exact=True).click()
        expect(phone_page.get_by_label("允许项目 AI 整理资料")).not_to_be_checked(timeout=10000)
        expect(phone_page.get_by_role("button",name="让 AI 整理")).to_be_hidden()
        assert phone_page.evaluate("document.documentElement.scrollWidth <= innerWidth")
        mobile.close()
        desktop.close()
        browser.close()
    assert not errors,errors
    print("通过：手机视口提交并关闭后才执行；全新电脑会话取回、预览、下载文件，模型设置同步。",flush=True)
    print("通过：手机上传共享资料，独立电脑会话查阅来源，AI 的新笔记能跨端下载、删除和恢复。",flush=True)


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("url")
    ap.add_argument("key_file",type=Path)
    ap.add_argument("fixture",type=Path)
    ap.add_argument("closed_flag",type=Path)
    ap.add_argument("--browser-exe",type=Path)
    ap.add_argument("--screens",type=Path)
    run(ap.parse_args())
