use std::{
    io::{Cursor, Read},
    mem,
};

use percent_encoding::percent_decode_str;
use roxmltree::{Document, Node, ParsingOptions};
use zip::ZipArchive;

use super::MAX_TEXT;

const PART_LIMIT: u64 = 8 * 1024 * 1024;
const PACKAGE_LIMIT: u64 = 16 * 1024 * 1024;
const PART_COUNT: usize = 128;
const WORD: &str = "wordprocessingml/";
const DRAWING: &str = "drawingml/";

pub(super) fn extract(format: &str, data: &[u8]) -> Option<String> {
    let mut package = Package {
        zip: ZipArchive::new(Cursor::new(data)).ok()?,
        left: PACKAGE_LIMIT,
    };
    match format {
        "docx" => word(&mut package),
        "xlsx" => workbook(&mut package),
        "pptx" => presentation(&mut package),
        _ => None,
    }
}

struct Package<'a> {
    zip: ZipArchive<Cursor<&'a [u8]>>,
    left: u64,
}

impl Package<'_> {
    fn xml(&mut self, path: &str) -> Option<String> {
        let part = self.zip.by_name(path).ok()?;
        let limit = self.left.min(PART_LIMIT);
        if part.size() > limit {
            return None;
        }
        let mut bytes = Vec::new();
        let read = part.take(limit + 1).read_to_end(&mut bytes);
        self.left = self.left.saturating_sub(bytes.len() as u64);
        read.ok()?;
        if bytes.len() as u64 > limit {
            return None;
        }
        String::from_utf8(bytes).ok()
    }
}

fn document(xml: &str) -> Option<Document<'_>> {
    Document::parse_with_options(
        xml,
        ParsingOptions {
            nodes_limit: 500_000,
            ..Default::default()
        },
    )
    .ok()
}

struct Text {
    value: String,
    left: usize,
}

impl Text {
    fn new() -> Self {
        Self {
            value: String::new(),
            left: MAX_TEXT,
        }
    }

    fn push(&mut self, text: &str) {
        for character in text.chars().take(self.left) {
            self.value.push(character);
            self.left -= 1;
        }
    }

    fn result(mut self) -> String {
        self.value.truncate(self.value.trim_end_matches('\n').len());
        self.value
    }
}

fn element(node: Node<'_, '_>, name: &str) -> bool {
    node.is_element() && node.tag_name().name() == name
}

fn family(node: Node<'_, '_>, name: &str, namespace: &str) -> bool {
    element(node, name)
        && node
            .tag_name()
            .namespace()
            .is_some_and(|uri| uri.contains(namespace))
}

fn word(package: &mut Package<'_>) -> Option<String> {
    let xml = package.xml("word/document.xml")?;
    let doc = document(&xml)?;
    let mut text = Text::new();
    for paragraph in doc.descendants().filter(|node| family(*node, "p", WORD)) {
        for part in paragraph
            .descendants()
            .filter(|node| family(*node, "t", WORD))
        {
            text.push(part.text().unwrap_or_default());
        }
        text.push("\n");
        if text.left == 0 {
            break;
        }
    }
    Some(text.result())
}

fn relationship_id<'a>(node: Node<'a, '_>) -> Option<&'a str> {
    node.attributes()
        .find(|attribute| {
            attribute.name() == "id"
                && attribute
                    .namespace()
                    .is_some_and(|uri| uri.ends_with("/relationships"))
        })
        .map(|attribute| attribute.value())
}

fn relationship_part(
    relationships: &Document<'_>,
    id: Option<&str>,
    kind: &str,
    directory: &str,
) -> Option<String> {
    let relation = relationships.root_element().children().find(|node| {
        element(*node, "Relationship")
            && id.is_none_or(|id| node.attribute("Id") == Some(id))
            && node
                .attribute("Type")
                .and_then(|value| value.rsplit('/').next())
                == Some(kind)
            && node
                .attribute("TargetMode")
                .is_none_or(|mode| mode == "Internal")
    })?;
    let target = percent_decode_str(relation.attribute("Target")?)
        .decode_utf8()
        .ok()?;
    if target.contains(['\\', ':', '\0', '?', '#']) {
        return None;
    }
    let mut path = Vec::new();
    if !target.starts_with('/') {
        path.push(directory);
    }
    for part in target
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
    {
        if part == ".." {
            path.pop()?;
        } else {
            path.push(part);
        }
    }
    (!path.is_empty()).then(|| path.join("/"))
}

fn rich_text(node: Node<'_, '_>) -> String {
    let mut text = String::new();
    for child in node.children().filter(Node::is_element) {
        if element(child, "t") {
            text.push_str(child.text().unwrap_or_default());
        } else if element(child, "r")
            && let Some(run) = child.children().find(|node| element(*node, "t"))
        {
            text.push_str(run.text().unwrap_or_default());
        }
    }
    text
}

fn shared_strings(package: &mut Package<'_>, relationships: &Document<'_>) -> Vec<String> {
    let path = relationship_part(relationships, None, "sharedStrings", "xl")
        .unwrap_or_else(|| "xl/sharedStrings.xml".to_owned());
    let Some(xml) = package.xml(&path) else {
        return Vec::new();
    };
    document(&xml)
        .filter(|doc| element(doc.root_element(), "sst"))
        .map(|doc| {
            doc.root_element()
                .children()
                .filter(|node| element(*node, "si"))
                .map(rich_text)
                .collect()
        })
        .unwrap_or_default()
}

fn workbook(package: &mut Package<'_>) -> Option<String> {
    let xml = package.xml("xl/workbook.xml")?;
    let relations = package.xml("xl/_rels/workbook.xml.rels")?;
    let workbook = document(&xml)?;
    let relations = document(&relations)?;
    let strings = shared_strings(package, &relations);
    let mut text = Text::new();
    for sheet in workbook
        .descendants()
        .filter(|node| element(*node, "sheet"))
        .take(PART_COUNT)
    {
        let Some(id) = relationship_id(sheet) else {
            continue;
        };
        let Some(path) = relationship_part(&relations, Some(id), "worksheet", "xl") else {
            continue;
        };
        let Some(xml) = package.xml(&path) else {
            continue;
        };
        let Some(worksheet) = document(&xml) else {
            continue;
        };
        let mut heading = sheet.attribute("name");
        let mut first_cell = true;
        for row in worksheet.descendants().filter(|node| element(*node, "row")) {
            for cell in row.children().filter(|node| element(*node, "c")) {
                let value = cell
                    .children()
                    .find(|node| element(*node, "v"))
                    .and_then(|node| node.text());
                let datatype = cell.attribute("t");
                let inline = (datatype == Some("inlineStr"))
                    .then(|| {
                        cell.children()
                            .find(|node| element(*node, "is"))
                            .map(rich_text)
                    })
                    .flatten();
                let value = match datatype {
                    Some("s") => value
                        .and_then(|index| strings.get(index.trim().parse::<usize>().ok()?))
                        .map(String::as_str),
                    Some("inlineStr") => inline.as_deref(),
                    Some("b") => value.map(|value| match value {
                        "1" => "TRUE",
                        "0" => "FALSE",
                        value => value,
                    }),
                    _ => value,
                }
                .filter(|value| !value.trim().is_empty());
                let formula = cell
                    .children()
                    .find(|node| element(*node, "f"))
                    .and_then(|node| node.text());
                if value.is_none() && formula.is_none() {
                    continue;
                }
                if let Some(name) = heading.take() {
                    text.push("工作表 ");
                    text.push(name);
                    text.push("\n");
                }
                if !mem::replace(&mut first_cell, false) {
                    text.push("\t");
                }
                if let Some(address) = cell.attribute("r") {
                    text.push(address);
                    text.push(": ");
                }
                if let Some(value) = value {
                    text.push(value);
                } else if let Some(formula) = formula {
                    text.push("=");
                    text.push(formula);
                }
                if text.left == 0 {
                    return Some(text.result());
                }
            }
            if !mem::replace(&mut first_cell, true) {
                text.push("\n");
            }
        }
    }
    Some(text.result())
}

fn presentation(package: &mut Package<'_>) -> Option<String> {
    let xml = package.xml("ppt/presentation.xml")?;
    let relations = package.xml("ppt/_rels/presentation.xml.rels")?;
    let slides = document(&xml)?;
    let relations = document(&relations)?;
    let mut text = Text::new();
    for (index, slide) in slides
        .descendants()
        .filter(|node| {
            element(*node, "sldId")
                && node
                    .parent()
                    .is_some_and(|parent| element(parent, "sldIdLst"))
        })
        .take(PART_COUNT)
        .enumerate()
    {
        let Some(id) = relationship_id(slide) else {
            continue;
        };
        let Some(path) = relationship_part(&relations, Some(id), "slide", "ppt") else {
            continue;
        };
        let Some(xml) = package.xml(&path) else {
            continue;
        };
        let Some(slide) = document(&xml) else {
            continue;
        };
        let mut heading = true;
        for paragraph in slide
            .descendants()
            .filter(|node| family(*node, "p", DRAWING))
        {
            let mut runs = paragraph
                .descendants()
                .filter(|node| family(*node, "t", DRAWING))
                .filter_map(|node| node.text())
                .filter(|text| !text.is_empty())
                .peekable();
            if runs.peek().is_none() {
                continue;
            }
            if mem::replace(&mut heading, false) {
                text.push(&format!("第 {} 张幻灯片\n", index + 1));
            }
            for run in runs {
                text.push(run);
            }
            text.push("\n");
            if text.left == 0 {
                return Some(text.result());
            }
        }
    }
    Some(text.result())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::{ZipWriter, write::SimpleFileOptions};

    fn package(parts: &[(&str, &str)]) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, xml) in parts {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(xml.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn workbook_fixture() -> Vec<u8> {
        package(&[
            (
                "xl/workbook.xml",
                r#"<workbook xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
                <sheets><sheet name="热板" r:id="second"/><sheet name="外部" r:id="external"/>
                <sheet name="标定" r:id="first"/></sheets></workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<Relationships>
                <Relationship Id="strings" Type="x/sharedStrings" Target="text/sst.xml"/>
                <Relationship Id="second" Type="x/worksheet" Target="/xl/worksheets/sheet2.xml"/>
                <Relationship Id="first" Type="x/worksheet" Target="worksheets/sheet1.xml"/>
                <Relationship Id="external" Type="x/worksheet" Target="https://example.com/table" TargetMode="External"/>
                </Relationships>"#,
            ),
            (
                "xl/text/sst.xml",
                r#"<sst><si><r><t>温</t></r><r><t>差</t></r></si><si/></sst>"#,
            ),
            (
                "xl/worksheets/sheet2.xml",
                r#"<worksheet><sheetData><row>
                <c r="A1" t="s"><v>0</v></c><c r="B1"><f>3/2</f><v>1.5</v></c>
                <c r="C1" t="b"><v>1</v></c><c r="D1" t="s"><v>99</v></c>
                </row></sheetData></worksheet>"#,
            ),
            (
                "xl/worksheets/sheet1.xml",
                r#"<worksheet><sheetData><row>
                <c r="A2" t="inlineStr"><is><t>校准完成</t></is></c>
                <c r="B2"><f>SUM(A1:A2)</f></c></row></sheetData></worksheet>"#,
            ),
        ])
    }

    #[test]
    fn workbook_uses_sheet_names_shared_strings_and_cached_values() {
        let bytes = workbook_fixture();
        assert_eq!(
            extract("xlsx", &bytes).unwrap(),
            "工作表 热板\nA1: 温差\tB1: 1.5\tC1: TRUE\n工作表 标定\nA2: 校准完成\tB2: =SUM(A1:A2)"
        );
    }

    #[test]
    fn presentation_reads_visible_text_in_presentation_order() {
        let bytes = package(&[
            (
                "ppt/presentation.xml",
                r#"<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
                xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
                <p:sldIdLst><p:sldId id="8" r:id="second"/><p:sldId id="9" r:id="first"/>
                </p:sldIdLst></p:presentation>"#,
            ),
            (
                "ppt/_rels/presentation.xml.rels",
                r#"<Relationships>
                <Relationship Id="second" Type="x/slide" Target="slides/slide2.xml"/>
                <Relationship Id="first" Type="x/slide" Target="slides/slide1.xml"/>
                </Relationships>"#,
            ),
            (
                "ppt/slides/slide1.xml",
                r#"<sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
                <a:p><a:r><a:t>结果</a:t></a:r></a:p></sld>"#,
            ),
            (
                "ppt/slides/slide2.xml",
                r#"<sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
                <a:p><a:r><a:t>设备</a:t></a:r><a:r><a:t>巡检</a:t></a:r></a:p>
                <a:p><a:r><a:t>12 月报告</a:t></a:r></a:p></sld>"#,
            ),
        ]);
        assert_eq!(
            extract("pptx", &bytes).unwrap(),
            "第 1 张幻灯片\n设备巡检\n12 月报告\n第 2 张幻灯片\n结果"
        );
    }

    #[test]
    fn old_empty_versions_can_be_read_without_rewriting_their_provenance() {
        use base64::{Engine, engine::general_purpose::STANDARD};
        use rusqlite::params;
        use serde_json::json;
        use uuid::Uuid;

        use crate::{auth, jobs, library, storage::Store};

        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        let mut db = store.connect().unwrap();
        let project = Uuid::new_v4().to_string();
        library::create_project(&mut db, &json!({"id":project,"name":"旧工作簿"})).unwrap();
        let token = auth::token::<32>().unwrap();
        store.pair("worker", &token).unwrap();
        let worker = auth::Device {
            id: "worker".into(),
            hash: auth::digest(token.as_bytes()),
        };
        let job = Uuid::new_v4().to_string();
        jobs::submit(
            &store,
            &mut db,
            json!({"id":job,"project":project,"kind":"chat",
            "target":"worker","provider":"minimax","prompt":"读取校准记录"}),
        )
        .unwrap();
        let run = jobs::claim(&store, &mut db, &worker, &json!({"caps":["minimax"]})).unwrap();
        let bytes = workbook_fixture();
        let sha = auth::digest(&bytes);
        for inline in [None, Some(bytes.as_slice())] {
            let material = Uuid::new_v4().to_string();
            library::material_action(&store, &mut db, &project, &json!({
                "action":"upload", "id":material, "name":"旧表.XLSX", "data":STANDARD.encode(&bytes)
            })).unwrap();
            db.execute("UPDATE materials SET extracted='' WHERE id=?1", [&material])
                .unwrap();
            db.execute(
                "UPDATE material_versions SET extracted='',legacy=?2 WHERE material=?1",
                params![material, inline],
            )
            .unwrap();
            let output = library::tool(&store, &mut db, &worker, &json!({
                "id":job,"lease":run["lease"],"tool":"read_material","arguments":{"id":material,"query":"校准完成"}
            })).unwrap();
            assert!(output["text"].as_str().unwrap().contains("A2: 校准完成"));
            assert_eq!(output["sha"], sha);
            assert_eq!(output["revision"], 1);
            let recorded: (String, i64) = db
                .query_row(
                    "SELECT sha,revision FROM material_reads
                WHERE job=?1 AND material=?2",
                    params![job, material],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert_eq!(recorded, (sha.clone(), 1));
            let unchanged: (String, String, i64) = db.query_row(
                "SELECT v.extracted,v.sha,v.revision FROM material_versions v WHERE material=?1",
                [&material], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?))).unwrap();
            assert_eq!(unchanged, (String::new(), sha.clone(), 1));
        }
    }
}
