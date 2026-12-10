use std::{borrow::Cow, collections::HashMap};

use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd, utils::TextMergeStream};
use ratex_layout::{LayoutOptions, layout, to_display_list, validate_layout};
use ratex_render::{RenderOptions, render_to_png};
use ratex_types::{color::Color, math_style::MathStyle};
use slint::{Image, Model, ModelRc, SharedString, StyledText};

use crate::{
    MessageBlock, MessageBlockKind, MessageCell, MessageSpan, MessageTableRow, MessageTask,
    api::decode_preview,
    view::{parse_source_url, rows},
};

const MARKDOWN: Options = Options::ENABLE_TABLES
    .union(Options::ENABLE_STRIKETHROUGH)
    .union(Options::ENABLE_TASKLISTS)
    .union(Options::ENABLE_MATH);
const MAX_FORMULA_BYTES: usize = 4096;
const MAX_NEW_FORMULAS: usize = 32;
const MAX_FORMULA_PIXELS: f64 = 160_000.0;

pub(crate) fn preview_text(source: &str) -> String {
    let mut plain = String::with_capacity(source.len());
    for event in Parser::new_ext(source, MARKDOWN) {
        match event {
            Event::Text(text)
            | Event::Code(text)
            | Event::InlineMath(text)
            | Event::DisplayMath(text)
            | Event::InlineHtml(text)
            | Event::Html(text) => plain.push_str(&text),
            Event::SoftBreak
            | Event::HardBreak
            | Event::Rule
            | Event::End(
                TagEnd::Paragraph
                | TagEnd::Heading(_)
                | TagEnd::Item
                | TagEnd::CodeBlock
                | TagEnd::TableCell,
            ) => plain.push(' '),
            _ => {}
        }
    }

    let mut compact = String::with_capacity(plain.len());
    for word in plain.split_whitespace() {
        if !compact.is_empty() {
            compact.push(' ');
        }
        compact.push_str(word);
    }
    compact
}

pub(crate) fn render(
    source: &str,
    previous: Option<&ModelRc<MessageBlock>>,
) -> ModelRc<MessageBlock> {
    if source.is_empty() {
        return ModelRc::default();
    }
    let normalized = normalize_latex(source);
    let mut formulas = Formulas::new(previous);
    let mut blocks = Vec::new();
    let mut prose = Inline::default();
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut quotes = 0;
    let mut events = TextMergeStream::new(Parser::new_ext(&normalized, MARKDOWN));
    while let Some(event) = events.next() {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                flush(&mut blocks, &mut prose, &lists, quotes);
                let mut heading = Inline::default();
                heading.open(Mark::Bold);
                for event in events.by_ref() {
                    if matches!(event, Event::End(TagEnd::Heading(_))) {
                        break;
                    }
                    heading.event(event, &mut formulas);
                }
                heading.close();
                let font_scale = match level {
                    HeadingLevel::H1 => 1.32,
                    HeadingLevel::H2 => 1.22,
                    _ => 1.12,
                };
                blocks.push(MessageBlock {
                    spans: rows(heading.finish()),
                    font_scale,
                    quoted: quotes > 0,
                    ..Default::default()
                });
            }
            Event::Start(Tag::CodeBlock(_)) => {
                flush(&mut blocks, &mut prose, &lists, quotes);
                let mut code = String::new();
                for event in events.by_ref() {
                    match event {
                        Event::End(TagEnd::CodeBlock) => break,
                        Event::Text(text) => code.push_str(&text),
                        _ => {}
                    }
                }
                if code.ends_with('\n') {
                    code.pop();
                }
                blocks.push(MessageBlock {
                    kind: MessageBlockKind::Code,
                    text: StyledText::from_plain_text(&code),
                    code_needs_fallback: !code.is_ascii(),
                    ..Default::default()
                });
            }
            Event::Start(Tag::Table(_)) => {
                flush(&mut blocks, &mut prose, &lists, quotes);
                blocks.push(read_table(&mut events, &mut formulas));
            }
            Event::DisplayMath(latex) => {
                flush(&mut blocks, &mut prose, &lists, quotes);
                blocks.push(MessageBlock {
                    kind: MessageBlockKind::Equation,
                    spans: rows(vec![formulas.get(&latex, true)]),
                    ..Default::default()
                });
            }
            Event::Rule => {
                flush(&mut blocks, &mut prose, &lists, quotes);
                blocks.push(MessageBlock {
                    kind: MessageBlockKind::Divider,
                    ..Default::default()
                });
            }
            Event::Start(Tag::List(start)) => {
                flush(&mut blocks, &mut prose, &lists, quotes);
                lists.push(start);
            }
            Event::End(TagEnd::List(_)) => {
                flush(&mut blocks, &mut prose, &lists, quotes);
                lists.pop();
            }
            Event::Start(Tag::Item) => {
                flush(&mut blocks, &mut prose, &lists, quotes);
                if let Some(Some(number)) = lists.last_mut() {
                    prose.literal(&format!("{number}.\u{a0} "));
                    *number = number.saturating_add(1);
                } else {
                    prose.literal("•\u{a0} ");
                }
            }
            Event::TaskListMarker(checked) => {
                // This marker follows the list item's start, before its text.
                prose.plain.clear();
                prose.markup.clear();
                prose.task = if checked {
                    MessageTask::Checked
                } else {
                    MessageTask::Unchecked
                };
            }
            Event::End(TagEnd::Item | TagEnd::Paragraph) => {
                flush(&mut blocks, &mut prose, &lists, quotes);
            }
            Event::Start(Tag::BlockQuote(_)) => {
                flush(&mut blocks, &mut prose, &lists, quotes);
                quotes += 1;
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                flush(&mut blocks, &mut prose, &lists, quotes);
                quotes -= 1;
            }
            event => prose.event(event, &mut formulas),
        }
    }
    flush(&mut blocks, &mut prose, &lists, quotes);
    rows(blocks)
}

fn flush(blocks: &mut Vec<MessageBlock>, prose: &mut Inline, lists: &[Option<u64>], quotes: i32) {
    let spans = prose.finish();
    let task = std::mem::take(&mut prose.task);
    if !spans.is_empty() || task != MessageTask::None {
        blocks.push(MessageBlock {
            spans: rows(spans),
            indent: lists.len().saturating_sub(1).min(8) as i32,
            quoted: quotes > 0,
            task,
            font_scale: 1.0,
            ..Default::default()
        });
    }
}

fn read_table<'a>(
    events: &mut impl Iterator<Item = Event<'a>>,
    formulas: &mut Formulas,
) -> MessageBlock {
    let mut rows_data = Vec::new();
    let mut cells = Vec::new();
    let mut cell = Inline::default();
    let mut columns = 0;
    for event in events {
        match event {
            Event::End(TagEnd::Table) => break,
            Event::End(TagEnd::TableCell) => {
                cells.push(MessageCell {
                    spans: rows(cell.finish()),
                });
            }
            Event::End(TagEnd::TableHead | TagEnd::TableRow) => {
                columns = columns.max(cells.len());
                rows_data.push(MessageTableRow {
                    cells: rows(std::mem::take(&mut cells)),
                });
            }
            event => cell.event(event, formulas),
        }
    }
    MessageBlock {
        kind: MessageBlockKind::Table,
        table: rows(rows_data),
        columns: columns as i32,
        ..Default::default()
    }
}

enum Mark {
    Bold,
    Italic,
    Strike,
    Link(Option<String>),
    Inherited,
}

impl Mark {
    fn start(&self) -> &str {
        match self {
            Self::Bold => "**",
            Self::Italic => "*",
            Self::Strike => "~~",
            Self::Link(Some(_)) => "[",
            Self::Link(None) | Self::Inherited => "",
        }
    }

    fn end(&self, markup: &mut String) {
        match self {
            Self::Link(Some(url)) => {
                markup.push_str("](<");
                markup.push_str(url);
                markup.push_str(">)");
            }
            Self::Link(None) => {}
            _ => markup.push_str(self.start()),
        }
    }
}

#[derive(Default)]
struct Inline {
    markup: String,
    plain: String,
    spans: Vec<MessageSpan>,
    marks: Vec<Mark>,
    task: MessageTask,
}

impl Inline {
    fn literal(&mut self, text: &str) {
        self.plain.push_str(text);
        for ch in text.chars() {
            if ch.is_ascii_punctuation() {
                self.markup.push('\\');
            }
            self.markup.push(ch);
        }
    }

    fn linkify(&mut self, mut text: &str) {
        if self.marks.iter().any(|mark| matches!(mark, Mark::Link(_))) {
            self.literal(text);
            return;
        }
        while let Some((start, end, add_scheme)) = bare_link(text) {
            self.literal(&text[..start]);
            let label = &text[start..end];
            let address = if add_scheme {
                Cow::Owned(format!("https://{label}"))
            } else {
                Cow::Borrowed(label)
            };
            self.open(Mark::Link(link_destination(&address)));
            self.literal(label);
            self.close();
            text = &text[end..];
        }
        self.literal(text);
    }

    fn open(&mut self, mark: Mark) {
        let mark = if matches!(mark, Mark::Bold)
            && self.marks.iter().any(|mark| matches!(mark, Mark::Bold))
        {
            // A heading already provides this style, but still owns the nested end tag.
            Mark::Inherited
        } else {
            mark
        };
        self.markup.push_str(mark.start());
        self.marks.push(mark);
    }

    fn close(&mut self) {
        if let Some(mark) = self.marks.pop() {
            mark.end(&mut self.markup);
        }
    }

    fn event(&mut self, event: Event<'_>, formulas: &mut Formulas) {
        match event {
            Event::Start(Tag::Strong) => self.open(Mark::Bold),
            Event::Start(Tag::Emphasis) => self.open(Mark::Italic),
            Event::Start(Tag::Strikethrough) => self.open(Mark::Strike),
            Event::Start(Tag::Link { dest_url, .. }) => {
                self.open(Mark::Link(link_destination(&dest_url)));
            }
            Event::End(
                TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough | TagEnd::Link,
            ) => {
                self.close();
            }
            Event::Text(text) => self.linkify(&text),
            Event::InlineHtml(text) | Event::Html(text) => self.literal(&text),
            Event::Code(text) => {
                self.plain.push_str(&text);
                let fence = "\x60".repeat(
                    text.split(|ch| ch != '\x60')
                        .map(str::len)
                        .max()
                        .unwrap_or(0)
                        + 1,
                );
                self.markup.push_str(&fence);
                self.markup.push(' ');
                self.markup.push_str(&text);
                self.markup.push(' ');
                self.markup.push_str(&fence);
            }
            Event::SoftBreak => self.literal(" "),
            Event::HardBreak => {
                self.plain.push('\n');
                self.markup.push_str("  \n");
            }
            Event::InlineMath(latex) => {
                self.flush();
                self.spans.push(formulas.get(&latex, false));
            }
            _ => {}
        }
    }

    fn flush(&mut self) {
        if !self.plain.trim().is_empty() {
            for mark in self.marks.iter().rev() {
                mark.end(&mut self.markup);
            }
            let text = StyledText::from_markdown(&self.markup)
                .unwrap_or_else(|_| StyledText::from_plain_text(&self.plain));
            self.spans.push(MessageSpan {
                text,
                ..Default::default()
            });
        }
        self.markup.clear();
        self.plain.clear();
        for mark in &self.marks {
            self.markup.push_str(mark.start());
        }
    }

    fn finish(&mut self) -> Vec<MessageSpan> {
        self.flush();
        self.markup.clear();
        self.marks.clear();
        std::mem::take(&mut self.spans)
    }
}

fn link_destination(address: &str) -> Option<String> {
    let url = parse_source_url(address)?;
    Some(
        url.as_str()
            .replace('&', "&amp;")
            .replace('<', "%3C")
            .replace('>', "%3E"),
    )
}

// Match a URL in prose without taking the surrounding sentence punctuation.
fn bare_link(text: &str) -> Option<(usize, usize, bool)> {
    for (start, _) in text.match_indices(['h', 'H', 'w', 'W']) {
        if text[..start].ends_with(|ch: char| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '@'))
        {
            continue;
        }
        let tail = &text[start..];
        let Some(prefix) = ["https://", "http://", "www."].into_iter().find(|prefix| {
            tail.get(..prefix.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
        }) else {
            continue;
        };
        let body = &tail[prefix.len()..];
        let mut parentheses = 0;
        let mut brackets = 0;
        let end = body
            .char_indices()
            .find_map(|(offset, ch)| {
                match ch {
                    '(' => parentheses += 1,
                    '[' => brackets += 1,
                    ')' if parentheses > 0 => parentheses -= 1,
                    ']' if brackets > 0 => brackets -= 1,
                    ')' | ']' | '<' | '>' | '"' | '\'' | '{' | '}' | '，' | '。' | '！' | '？'
                    | '；' | '：' | '、' | '（' | '）' | '【' | '】' | '《' | '》' | '〈'
                    | '〉' | '「' | '」' | '『' | '』' | '“' | '”' | '‘' | '’' | '…' =>
                    {
                        return Some(offset);
                    }
                    _ if ch.is_whitespace() || ch.is_control() => return Some(offset),
                    _ => {}
                }
                None
            })
            .unwrap_or(body.len());
        let body = body[..end].trim_end_matches(['.', ',', ';', ':', '!', '?']);
        if !body.is_empty() {
            return Some((start, start + prefix.len() + body.len(), prefix == "www."));
        }
    }
    None
}

struct Formulas {
    rendered: HashMap<(SharedString, bool), MessageSpan>,
    budget: usize,
}

impl Formulas {
    fn new(previous: Option<&ModelRc<MessageBlock>>) -> Self {
        let mut rendered = HashMap::new();
        if let Some(blocks) = previous {
            for block in blocks.iter() {
                for span in block.spans.iter() {
                    if !span.latex.is_empty() {
                        rendered.insert(
                            (span.latex.clone(), block.kind == MessageBlockKind::Equation),
                            span,
                        );
                    }
                }
                for row in block.table.iter() {
                    for cell in row.cells.iter() {
                        for span in cell.spans.iter() {
                            if !span.latex.is_empty() {
                                rendered.insert((span.latex.clone(), false), span);
                            }
                        }
                    }
                }
            }
        }
        Self {
            rendered,
            budget: MAX_NEW_FORMULAS,
        }
    }

    fn get(&mut self, latex: &str, display: bool) -> MessageSpan {
        let key = (SharedString::from(latex), display);
        if let Some(previous) = self.rendered.get(&key) {
            return previous.clone();
        }
        let mut span = MessageSpan {
            text: StyledText::from_plain_text(latex),
            latex: key.0.clone(),
            ..Default::default()
        };
        if self.budget > 0 && latex.len() <= MAX_FORMULA_BYTES {
            self.budget -= 1;
            if let Some((image, width_em, height_em)) = typeset(latex, display) {
                span.formula = image;
                span.width_em = width_em;
                span.height_em = height_em;
            }
            self.rendered.insert(key, span.clone());
        }
        span
    }
}

fn typeset(latex: &str, display: bool) -> Option<(Image, f32, f32)> {
    let parsed = ratex_parser::parse(latex).ok()?;
    let style = if display {
        MathStyle::Display
    } else {
        MathStyle::Text
    };
    let options = LayoutOptions::default()
        .with_style(style)
        .with_color(Color::new(0.14, 0.17, 0.14, 1.0));
    let tree = layout(&parsed, &options);
    validate_layout(&tree).ok()?;
    let list = to_display_list(&tree);
    let padding = 0.10;
    let width = list.width + padding * 2.0;
    let height = list.height + list.depth + padding * 2.0;
    let pixels_per_em = 36.0_f64
        .min(1300.0 / width)
        .min(520.0 / height)
        .min((MAX_FORMULA_PIXELS / (width * height)).sqrt());
    if !(width.is_finite()
        && height.is_finite()
        && width > 0.0
        && height > 0.0
        && pixels_per_em >= 4.0)
    {
        return None;
    }
    let png = render_to_png(
        &list,
        &RenderOptions {
            font_size: pixels_per_em as f32,
            padding: (padding * pixels_per_em) as f32,
            background_color: Color::new(0.0, 0.0, 0.0, 0.0),
            ..Default::default()
        },
    )
    .ok()?;
    let pixels = decode_preview(&png).ok()?;
    Some((Image::from_rgba8(pixels), width as f32, height as f32))
}

// CommonMark protects code and existing dollar math before converting the other TeX delimiters.
fn normalize_latex(source: &str) -> Cow<'_, str> {
    if !source.contains("\\(") && !source.contains("\\[") {
        return Cow::Borrowed(source);
    }
    let mut result = String::with_capacity(source.len());
    let mut copied = 0;
    for (event, range) in Parser::new_ext(source, MARKDOWN).into_offset_iter() {
        if matches!(
            event,
            Event::Code(_)
                | Event::Start(Tag::CodeBlock(_) | Tag::HtmlBlock | Tag::Link { .. })
                | Event::InlineMath(_)
                | Event::DisplayMath(_)
        ) && range.start >= copied
        {
            normalize_segment(&source[copied..range.start], &mut result);
            result.push_str(&source[range.clone()]);
            copied = range.end;
        }
    }
    normalize_segment(&source[copied..], &mut result);
    Cow::Owned(result)
}

fn normalize_segment(source: &str, result: &mut String) {
    let mut parentheses = closing_offsets(source, "\\)").peekable();
    let mut brackets = closing_offsets(source, "\\]").peekable();
    let mut cursor = 0;
    while let Some(offset) = source[cursor..].find('\\') {
        let open = cursor + offset;
        result.push_str(&source[cursor..open]);
        let (closing, math) = match source.as_bytes().get(open + 1) {
            Some(b'(') => (&mut parentheses, "$"),
            Some(b'[') => (&mut brackets, "$$"),
            Some(b'\\') => {
                result.push_str("\\\\");
                cursor = open + 2;
                continue;
            }
            _ => {
                result.push('\\');
                cursor = open + 1;
                continue;
            }
        };
        let body = open + 2;
        while closing.peek().is_some_and(|&end| end < body) {
            closing.next();
        }
        if let Some(end) = closing.next() {
            result.push_str(math);
            result.push_str(source[body..end].trim());
            result.push_str(math);
            cursor = end + 2;
        } else {
            result.push_str(&source[open..body]);
            cursor = body;
        }
    }
    result.push_str(&source[cursor..]);
}

fn closing_offsets<'a>(source: &'a str, delimiter: &'a str) -> impl Iterator<Item = usize> + 'a {
    source
        .match_indices(delimiter)
        .filter_map(move |(offset, _)| {
            let escapes = source.as_bytes()[..offset]
                .iter()
                .rev()
                .take_while(|&&byte| byte == b'\\')
                .count();
            escapes.is_multiple_of(2).then_some(offset)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::platform::{
        Platform, WindowAdapter, WindowEvent,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    };
    use slint::{ComponentHandle, PhysicalSize, Rgb8Pixel};
    use std::rc::Rc;

    struct TestWindow(Rc<MinimalSoftwareWindow>);

    impl Platform for TestWindow {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(self.0.clone())
        }
    }

    const SAMPLE: &str = r"# 验收标题

**加粗**，行内公式 $\textcolor{blue}{E=mc^2}$ 和 \(x_i\)。

$$
\textcolor{red}{\int_0^1 x^2\,dx = \frac13}
$$

\[
\textcolor{green}{\frac{1}{2}+\sqrt{x}}
\]

- 列表项
- 第二项

| 参数 | 值 |
| --- | --- |
| 温度 | 42 |

~~~rust
let math = r\$\frac{1}{2}\$;
~~~";

    #[test]
    fn parses_message_structure_and_renders_actual_fraction_and_inline_assets() {
        let blocks = render(SAMPLE, None);
        let blocks: Vec<_> = blocks.iter().collect();
        assert_eq!(blocks.len(), 8);
        assert!(blocks[0].font_scale > 1.0);
        assert_eq!(
            blocks[0].spans.row_data(0).unwrap().text,
            StyledText::from_markdown("**验收标题**").unwrap()
        );
        let inline: Vec<_> = blocks[1]
            .spans
            .iter()
            .filter(|span| span.width_em > 0.0)
            .collect();
        assert_eq!(inline.len(), 2);
        assert!(inline.iter().all(|span| span.formula.size().width > 0));
        assert_eq!(blocks[2].kind, MessageBlockKind::Equation);
        let formula = blocks[2].spans.row_data(0).unwrap();
        assert!(formula.height_em > 1.0 && formula.formula.size().height > 20);
        assert_eq!(blocks[3].kind, MessageBlockKind::Equation);
        assert!(blocks[3].spans.row_data(0).unwrap().formula.size().width > 0);
        assert_eq!(blocks[6].columns, 2);
        assert_eq!(blocks[6].table.row_count(), 2);
        assert_eq!(blocks[7].kind, MessageBlockKind::Code);
        assert_eq!(
            blocks[7].text,
            StyledText::from_plain_text(r"let math = r\$\frac{1}{2}\$;")
        );
    }

    #[test]
    fn long_heading_wraps_and_task_boxes_do_not_depend_on_text_glyphs() {
        use slint::{LogicalPosition, platform::PointerEventButton};
        use std::cell::RefCell;

        let website = "https://example.org/heading-end";
        let title = "VeryLongUnbrokenChineseCourseReference".repeat(4);
        let sample =
            format!("# **{title}** [Heading link]({website})\n\n- [ ] 整理题目\n- [x] 完成\n");
        let blocks = render(&sample, None);
        let heading = blocks.row_data(0).unwrap();
        assert_eq!(
            heading.spans.row_data(0).unwrap().text,
            StyledText::from_markdown(&format!("**{title} [Heading link](<{website}>)**")).unwrap(),
        );
        for (index, task, text) in [
            (1, MessageTask::Unchecked, "整理题目"),
            (2, MessageTask::Checked, "完成"),
        ] {
            let block = blocks.row_data(index).unwrap();
            assert_eq!(block.task, task);
            assert_eq!(
                block.spans.row_data(0).unwrap().text,
                StyledText::from_plain_text(text)
            );
        }

        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(TestWindow(window.clone()))).unwrap();
        let ui = crate::MainWindow::new().unwrap();
        ui.set_connected(true);
        ui.set_settings_open(false);
        ui.set_use_window_insets(true);
        ui.set_follow_latest(false);
        ui.set_turns(rows(vec![crate::TimelineItem {
            id: "heading-and-tasks".into(),
            result: sample.into(),
            result_blocks: blocks,
            status: "已完成".into(),
            ..Default::default()
        }]));
        let clicked = Rc::new(RefCell::new(Vec::new()));
        ui.on_open_message_link({
            let clicked = clicked.clone();
            move |url| clicked.borrow_mut().push(url)
        });
        const WIDTH: usize = 360;
        const HEIGHT: usize = 680;
        window.set_size(PhysicalSize::new(WIDTH as u32, HEIGHT as u32));
        ui.show().unwrap();
        let mut pixels = vec![Rgb8Pixel::default(); WIDTH * HEIGHT];
        window.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, WIDTH);
        });
        let brand = |pixel: &Rgb8Pixel| (pixel.r, pixel.g, pixel.b) == (0x2e, 0x51, 0x41);
        let heading_link = pixels
            .as_chunks::<WIDTH>()
            .0
            .iter()
            .enumerate()
            .skip(130)
            .take(390)
            .find_map(|(y, row)| {
                row.windows(32)
                    .position(|run| run.iter().all(brand))
                    .map(|x| (x, y))
            })
            .expect("the final link wraps into the message column");
        let position = LogicalPosition::new(heading_link.0 as f32 + 9., heading_link.1 as f32 - 4.);
        let button = PointerEventButton::Left;
        ui.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        ui.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
        assert_eq!(clicked.take(), [SharedString::from(website)]);
        assert!(
            pixels
                .as_chunks::<WIDTH>()
                .0
                .iter()
                .skip(heading_link.1 + 1)
                .take(80)
                .any(|row| row[10..32].windows(8).any(|run| run.iter().all(brand))),
            "a checked task draws a filled box beside its text"
        );
    }

    #[test]
    fn code_blocks_keep_directory_tree_glyphs_and_select_the_bundled_font() {
        let markdown = "```\n项目资料/\n├── 本地.md\n└── 图片/\n```";
        let block = render(markdown, None).row_data(0).unwrap();
        assert!(block.code_needs_fallback);
        assert_eq!(
            block.text,
            StyledText::from_plain_text("项目资料/\n├── 本地.md\n└── 图片/")
        );
    }

    #[test]
    fn streamed_math_closes_in_place_and_reuses_its_rendered_image() {
        let first = render(r"目前 \(E=mc^", None);
        assert_eq!(first.row_count(), 1);
        assert!(
            first
                .row_data(0)
                .unwrap()
                .spans
                .iter()
                .all(|span| span.width_em == 0.0)
        );

        let complete = render(r"目前 \(E=mc^2\)", Some(&first));
        let original = complete.row_data(0).unwrap().spans.row_data(1).unwrap();
        assert_eq!(original.latex, "E=mc^2");
        assert!(original.formula.size().width > 0);

        let extended = render(r"目前 \(E=mc^2\)，继续输出。", Some(&complete));
        let span = extended.row_data(0).unwrap().spans.row_data(1).unwrap();
        assert_eq!(span.formula, original.formula);

        let code = render(r"代码中的 `\(x\)` 不渲染公式。", None);
        let text = code.row_data(0).unwrap().spans.row_data(0).unwrap();
        assert!(text.latex.is_empty());
    }

    #[test]
    fn prose_links_keep_parameters_and_exclude_surrounding_punctuation() {
        let source = "\
打开（https://example.org/guide_(v2)?k_v=12&amp;lang=zh#start），\
再看 [发布说明][ref]、<https://example.org/download> 和 www.example.net。

[ref]: https://example.org/release";
        let expected = "\
打开（[https://example.org/guide_(v2)?k_v=12&amp;lang=zh#start](<https://example.org/guide_(v2)?k_v=12&amp;lang=zh#start>)），\
再看 [发布说明](https://example.org/release)、[https://example.org/download](https://example.org/download) \
和 [www.example.net](https://www.example.net/)。";
        let actual = render(source, None);
        assert_eq!(actual.row_count(), 1);
        assert_eq!(
            actual.row_data(0).unwrap().spans.row_data(0).unwrap().text,
            StyledText::from_markdown(expected).unwrap(),
        );
    }

    #[test]
    fn urls_in_code_or_with_embedded_credentials_stay_as_text() {
        let markdown = "\x60https://example.org\x60，https://user:password@example.org\n\n\
                        \x60\x60\x60\nhttps://example.org\n\x60\x60\x60";
        let actual = render(markdown, None);
        let first = actual.row_data(0).unwrap().spans.row_data(0).unwrap().text;
        assert_eq!(
            first,
            StyledText::from_markdown(
                "\x60https://example.org\x60，https://user:password@example.org"
            )
            .unwrap(),
        );
        let code = actual.row_data(1).unwrap();
        assert_eq!(code.kind, MessageBlockKind::Code);
        assert_eq!(
            code.text,
            StyledText::from_plain_text("https://example.org")
        );
    }

    #[test]
    fn questionable_markup_does_not_create_an_unsafe_link_or_hide_following_text() {
        let blocks = render(
            "[本地](file:///private) [脚本](javascript:alert) 正文",
            None,
        );
        let span = blocks.row_data(0).unwrap().spans.row_data(0).unwrap();
        assert_eq!(
            span.text,
            StyledText::from_markdown("本地 脚本 正文").unwrap()
        );
        let invalid = render(r"$$\invalidunknowncommand$$", None);
        let span = invalid.row_data(0).unwrap().spans.row_data(0).unwrap();
        assert_eq!(span.width_em, 0.0);
        assert_eq!(
            span.text,
            StyledText::from_plain_text(r"\invalidunknowncommand")
        );
    }

    #[test]
    fn chat_links_dispatch_by_click_in_desktop_and_mobile_layouts() {
        use slint::{LogicalPosition, platform::PointerEventButton};
        use std::cell::RefCell;

        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(TestWindow(window.clone()))).unwrap();
        let ui = crate::MainWindow::new().unwrap();
        ui.set_connected(true);
        ui.set_settings_open(false);
        let actions = Rc::new(RefCell::new(Vec::new()));
        ui.on_open_message_link({
            let actions = actions.clone();
            move |url| actions.borrow_mut().push(url)
        });
        ui.show().unwrap();
        for (mobile, width) in [(false, 1080), (true, 400)] {
            ui.set_use_window_insets(mobile);
            window.set_size(PhysicalSize::new(width, 640));
            // Exercise the same native callback from the user bubble and a live assistant reply.
            let prompt = "https://example.org/start";
            let reply = "[显示说明](https://example.org/guide/?page=1&lang=zh)";
            ui.set_turns(rows(vec![crate::TimelineItem {
                id: "links".into(),
                prompt: prompt.into(),
                prompt_blocks: render(prompt, None),
                live_reply: reply.into(),
                live_blocks: render(reply, None),
                ..Default::default()
            }]));
            ui.window().request_redraw();
            let mut pixels = vec![Rgb8Pixel::default(); width as usize * 640];
            window.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, width as usize);
            });

            let mut links = Vec::new();
            for y in 55..300 {
                let row = &pixels[y * width as usize..(y + 1) * width as usize];
                // Links have a solid underline in the theme's link color.
                if links
                    .last()
                    .is_none_or(|(_, previous_y)| y > previous_y + 20)
                    && let Some((x, _)) = row.windows(10).enumerate().find(|(x, run)| {
                        *x > if mobile { 10 } else { 300 }
                            && run.iter().all(|p| (p.r, p.g, p.b) == (0x2e, 0x51, 0x41))
                    })
                {
                    links.push((x, y));
                }
            }
            assert_eq!(
                links.len(),
                2,
                "expected two visible links, mobile={mobile}: {links:?}"
            );
            for (x, y) in links {
                let position = LogicalPosition::new(x as f32 + 7., y as f32 - 4.);
                let button = PointerEventButton::Left;
                ui.window()
                    .dispatch_event(WindowEvent::PointerPressed { position, button });
                ui.window()
                    .dispatch_event(WindowEvent::PointerReleased { position, button });
            }
            assert_eq!(
                actions.take(),
                [prompt, "https://example.org/guide/?page=1&lang=zh"].map(SharedString::from),
                "clicked links, mobile={mobile}",
            );
        }
    }

    #[test]
    fn shared_native_layout_draws_inline_and_display_math_at_phone_and_desktop_widths() {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(TestWindow(window.clone()))).unwrap();
        let ui = crate::MainWindow::new().unwrap();
        ui.set_connected(true);
        ui.set_settings_open(false);
        ui.set_turns(rows(vec![crate::TimelineItem {
            id: "formula".into(),
            status: "已完成".into(),
            result: SAMPLE.into(),
            result_blocks: render(SAMPLE, None),
            ..Default::default()
        }]));
        ui.show().unwrap();

        for (width, height, scale) in [(1080, 800, 1.0), (416, 840, 1.3)] {
            ui.set_use_window_insets(scale > 1.0);
            ui.window().dispatch_event(WindowEvent::ScaleFactorChanged {
                scale_factor: scale,
            });
            window.set_size(PhysicalSize::new(width, height));
            let mut pixels = vec![Rgb8Pixel::default(); (width * height) as usize];
            ui.window().request_redraw();
            window.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, width as usize);
            });
            assert!(
                pixels.iter().any(|p| p.b > 170
                    && p.b > p.r.saturating_add(45)
                    && p.b > p.g.saturating_add(45)),
                "inline formula at width {width}"
            );
            assert!(
                pixels.iter().any(|p| p.r > 160
                    && p.r > p.b.saturating_add(45)
                    && p.r > p.g.saturating_add(45)),
                "dollar-delimited display formula at width {width}"
            );
            assert!(
                pixels.iter().any(|p| p.g > 100
                    && p.g > p.b.saturating_add(45)
                    && p.g > p.r.saturating_add(45)),
                "bracket-delimited display formula at width {width}"
            );
        }

        let raman = r"入射光和散射光的波数差叫作**拉曼位移**，通常用 \(\mathrm{cm}^{-1}\) 表示。位移的大小对应分子或晶格的振动能级差，因此一组拉曼峰可以像指纹一样帮助识别物质。例如，金刚石的典型拉曼峰位于约 \(\textcolor{blue}{1332\,\mathrm{cm}^{-1}}\)。";
        ui.set_follow_latest(false);
        ui.set_conversation_offset(0.);
        ui.set_use_window_insets(true);
        ui.set_turns(rows(vec![crate::TimelineItem {
            id: "landscape-formula".into(),
            status: "已完成".into(),
            detail: "Linux AMD64 · 中枢 · 测试模型".into(),
            result: raman.into(),
            result_blocks: render(raman, None),
            ..Default::default()
        }]));
        for (width, height, scale) in [(1368, 640, 1.8), (1080, 520, 1.5), (960, 480, 1.5)] {
            ui.window().dispatch_event(WindowEvent::ScaleFactorChanged {
                scale_factor: scale,
            });
            window.set_size(PhysicalSize::new(width, height));
            let mut pixels = vec![Rgb8Pixel::default(); (width * height) as usize];
            ui.window().request_redraw();
            window.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, width as usize);
            });

            let mut viewport = pixels.chunks_exact(width as usize).enumerate();
            let formula_bottom = viewport
                .clone()
                .rposition(|(_, row)| {
                    row.iter().any(|p| {
                        p.b > 170 && p.b > p.r.saturating_add(45) && p.b > p.g.saturating_add(45)
                    })
                })
                .expect("the last inline formula is visible");
            let metadata_top = viewport
                .position(|(y, row)| {
                    y > 48 && row.iter().any(|p| (p.r, p.g, p.b) == (0x61, 0x68, 0x5e))
                })
                .expect("the execution metadata is visible below the message");
            assert!(
                formula_bottom < metadata_top,
                "the formula at row {formula_bottom} overlaps metadata at {metadata_top} in {width} × {height}"
            );
        }
    }
}
