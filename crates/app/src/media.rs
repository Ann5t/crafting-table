use crate::{Action, MAX_IMPORTED_FILES, MainWindow, MediaKind, TimelineItem, worker::Command};
use slint::{Image, Model, SharedString};

#[derive(Clone)]
pub(crate) struct MediaItem {
    id: SharedString,
    kind: MediaKind,
    title: SharedString,
    page: u16,
}

impl From<&TimelineItem> for MediaItem {
    fn from(row: &TimelineItem) -> Self {
        Self {
            id: row.id.clone(),
            kind: row.media,
            title: row.attachment.clone(),
            page: 1,
        }
    }
}

impl MediaItem {
    fn extra(file: crate::ExtraChatFile) -> Self {
        Self {
            id: file.id,
            kind: file.kind,
            title: file.name,
            page: 1,
        }
    }

    fn result(row: &TimelineItem, index: usize, title: SharedString) -> Self {
        Self {
            id: row.id.clone(),
            kind: MediaKind::Pages,
            title,
            page: (index + 1) as u16,
        }
    }

    fn preview(&self, page: u16, thumbnail: bool, modern: bool) -> Command {
        Command::Preview {
            job: self.id.to_string(),
            page,
            original: self.kind != MediaKind::Pages,
            thumbnail,
            modern,
        }
    }
}

pub(crate) struct Gallery {
    items: Vec<MediaItem>,
    position: usize,
    pdf_pages: Option<u16>,
    stored_path: Option<Vec<String>>,
}

fn extension(name: &str) -> &str {
    name.rsplit_once('.').map_or("", |(_, ext)| ext)
}

pub(crate) fn file_format(name: &str) -> SharedString {
    let ext = std::path::Path::new(name)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or("");
    if ext.len() <= 8 && ext.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        ext.to_ascii_uppercase().into()
    } else {
        SharedString::default()
    }
}

fn office(ext: &str) -> bool {
    ["docx", "xlsx", "pptx"]
        .iter()
        .any(|format| ext.eq_ignore_ascii_case(format))
}

pub(crate) fn stored_kind(name: &str, version_preview: bool) -> MediaKind {
    match extension(name).to_ascii_lowercase().as_str() {
        "md" | "txt" | "json" | "csv" | "tsv" | "log" => MediaKind::Document,
        "png" | "jpg" | "jpeg" | "webp" | "gif" => MediaKind::Image,
        "pdf" if version_preview => MediaKind::Pdf,
        ext if version_preview && office(ext) => MediaKind::Document,
        _ => MediaKind::File,
    }
}

impl Gallery {
    pub(crate) fn open(ui: &MainWindow, id: &str, result_page: i32) -> Option<Self> {
        let rows = ui.get_turns();
        let row = rows.iter().find(|row| {
            row.id.as_str() == id
                || row
                    .extra_attachments
                    .iter()
                    .any(|file| file.id.as_str() == id)
        })?;
        let (items, position, pdf_pages) = if result_page > 0 {
            let items: Vec<_> = row
                .page_files
                .iter()
                .enumerate()
                .map(|(index, file)| MediaItem::result(&row, index, file.name))
                .collect();
            if result_page as usize > items.len() {
                return None;
            }
            (items, result_page as usize, None)
        } else {
            let selected = if row.id.as_str() == id {
                MediaItem::from(&row)
            } else {
                MediaItem::extra(
                    row.extra_attachments
                        .iter()
                        .find(|file| file.id.as_str() == id)?,
                )
            };
            match selected.kind {
                MediaKind::None | MediaKind::Pages => return None,
                MediaKind::Image => {
                    let items: Vec<_> = rows
                        .iter()
                        .flat_map(|row| {
                            let primary =
                                (row.media == MediaKind::Image).then(|| MediaItem::from(&row));
                            let extras = row
                                .extra_attachments
                                .iter()
                                .filter(|file| file.kind == MediaKind::Image)
                                .map(MediaItem::extra);
                            primary.into_iter().chain(extras).collect::<Vec<_>>()
                        })
                        .collect();
                    let position = items.iter().position(|item| item.id.as_str() == id)? + 1;
                    (items, position, None)
                }
                MediaKind::Pdf => (
                    vec![selected],
                    1,
                    Some(u16::try_from(row.media_pages).ok()?.max(1)),
                ),
                MediaKind::Document | MediaKind::File => (vec![selected], 1, None),
            }
        };
        Some(Self {
            items,
            position,
            pdf_pages,
            stored_path: None,
        })
    }

    pub(crate) fn stored_file(name: &str, path: Vec<String>, version_preview: bool) -> Self {
        let kind = stored_kind(name, version_preview);
        Self {
            items: vec![MediaItem {
                title: name.into(),
                kind,
                id: SharedString::default(),
                page: 1,
            }],
            position: 1,
            pdf_pages: (kind == MediaKind::Pdf).then_some(1),
            stored_path: Some(path),
        }
    }

    fn current(&self) -> &MediaItem {
        &self.items[if self.pdf_pages.is_some() {
            0
        } else {
            self.position - 1
        }]
    }

    fn count(&self) -> usize {
        self.pdf_pages.map_or(self.items.len(), usize::from)
    }

    pub(crate) fn step(&mut self, by: i32) -> bool {
        if !matches!(by, -1 | 1) {
            return false;
        }
        let next = self.position.saturating_add_signed(by as isize);
        if !(1..=self.count()).contains(&next) {
            return false;
        }
        self.position = next;
        true
    }

    pub(crate) fn is_pdf(&self) -> bool {
        self.pdf_pages.is_some()
    }

    pub(crate) fn request(
        &self,
        ui: &MainWindow,
        modern: bool,
        thumbnail: bool,
    ) -> Option<Command> {
        let item = self.current();
        ui.set_preview_title(item.title.clone());
        ui.set_preview_kind(item.kind);
        ui.set_preview_position(self.position as i32);
        ui.set_preview_count(self.count() as i32);
        ui.set_preview_error("".into());
        ui.set_preview_text("".into());
        ui.set_preview_image(Image::default());
        ui.set_preview_loading(item.kind != MediaKind::File);
        self.command(modern, thumbnail)
    }

    pub(crate) fn command(&self, modern: bool, thumbnail: bool) -> Option<Command> {
        let item = self.current();
        match item.kind {
            MediaKind::File | MediaKind::None => None,
            MediaKind::Document => Some(self.stored_path.as_ref().map_or_else(
                || Command::AttachmentText(item.id.to_string()),
                |path| {
                    let mut path = path.clone();
                    if office(extension(&item.title)) {
                        path.push("text".into());
                    }
                    Command::TextPreview(path)
                },
            )),
            MediaKind::Image if let Some(path) = &self.stored_path => {
                Some(Command::ImagePreview(path.clone()))
            }
            MediaKind::Pdf if let Some(path) = &self.stored_path => Some(Command::PdfPreview {
                path: path.clone(),
                page: self.position as u16,
                thumbnail,
            }),
            _ => Some(item.preview(
                if self.pdf_pages.is_some() {
                    self.position as u16
                } else {
                    item.page
                },
                thumbnail,
                modern,
            )),
        }
    }

    pub(crate) fn received(&mut self, ui: &MainWindow, image: Image, pages: Option<u16>) {
        if self.is_pdf() && ui.get_preview_image().size().width == 0 {
            let dimensions = image.size();
            ui.set_preview_pdf_aspect(dimensions.width as f32 / dimensions.height.max(1) as f32);
        }
        if self.pdf_pages.is_some()
            && let Some(pages) = pages
        {
            self.pdf_pages = Some(pages);
            ui.set_preview_count(i32::from(pages));
        }
        ui.set_preview_loading(false);
        ui.set_preview_image(image);
    }

    pub(crate) fn stored_download(&self) -> Option<Command> {
        Some(Command::Download {
            path: self.stored_path.clone()?,
            name: self.current().title.to_string(),
        })
    }

    pub(crate) fn attachment_download(&self) -> (Action, SharedString, i32) {
        let item = self.current();
        let action = if item.kind == MediaKind::Pages {
            Action::DownloadPage
        } else {
            Action::DownloadAttachment
        };
        (action, item.id.clone(), i32::from(item.page))
    }
}

pub(crate) enum ThumbnailTarget {
    Chat(MediaItem),
    Output { job: SharedString, id: SharedString },
}

pub(crate) fn next_thumbnail(
    ui: &MainWindow,
    supports_output: impl Fn(&str) -> bool,
    output_version: impl Fn(&str, i32) -> Option<Vec<String>>,
) -> Option<(ThumbnailTarget, Command)> {
    let renderable = |kind| matches!(kind, MediaKind::Image | MediaKind::Pdf);
    let model = ui.get_turns();
    for (index, mut row) in (0..model.row_count())
        .rev()
        .filter_map(|index| model.row_data(index).map(|row| (index, row)))
        .filter(|(_, row)| {
            renderable(row.media)
                || row
                    .extra_attachments
                    .iter()
                    .any(|file| renderable(file.kind))
                || row.page_files.row_count() > 0
                || row.outputs.iter().any(|file| supports_output(&file.format))
        })
        .take(8)
    {
        if renderable(row.media) && !row.thumbnail_requested {
            row.thumbnail_requested = true;
            let item = MediaItem::from(&row);
            model.set_row_data(index, row);
            let command = item.preview(1, true, true);
            return Some((ThumbnailTarget::Chat(item), command));
        }
        if let Some((index, mut file)) = row
            .extra_attachments
            .iter()
            .take(MAX_IMPORTED_FILES)
            .enumerate()
            .find(|(_, file)| renderable(file.kind) && !file.thumbnail_requested)
        {
            file.thumbnail_requested = true;
            let item = MediaItem::extra(file.clone());
            row.extra_attachments.set_row_data(index, file);
            let command = item.preview(1, true, true);
            return Some((ThumbnailTarget::Chat(item), command));
        }
        if let Some((index, mut file)) = row
            .page_files
            .iter()
            .take(6)
            .enumerate()
            .find(|(_, file)| !file.requested)
        {
            file.requested = true;
            let item = MediaItem::result(&row, index, file.name.clone());
            row.page_files.set_row_data(index, file);
            let command = item.preview(item.page, true, true);
            return Some((ThumbnailTarget::Chat(item), command));
        }
        if let Some((index, mut output, path)) = row
            .outputs
            .iter()
            .enumerate()
            .filter(|(_, output)| supports_output(&output.format))
            .take(6)
            .filter(|(_, output)| !output.thumbnail_requested)
            .find_map(|(index, output)| {
                output_version(&row.id, index as i32).map(|path| (index, output, path))
            })
        {
            let target = ThumbnailTarget::Output {
                job: row.id,
                id: output.id.clone(),
            };
            output.thumbnail_requested = true;
            row.outputs.set_row_data(index, output);
            return Some((
                target,
                Command::PdfPreview {
                    path,
                    page: 1,
                    thumbnail: true,
                },
            ));
        }
    }
    None
}

pub(crate) fn show_thumbnail(
    ui: &MainWindow,
    target: &ThumbnailTarget,
    image: Image,
    pages: Option<u16>,
) {
    let model = ui.get_turns();
    let item = match target {
        ThumbnailTarget::Chat(item) => item,
        ThumbnailTarget::Output { job, id } => {
            if let Some(row) = model.iter().find(|row| row.id == *job)
                && let Some((index, mut file)) = row
                    .outputs
                    .iter()
                    .enumerate()
                    .find(|(_, file)| file.id == *id)
            {
                file.thumbnail = image;
                row.outputs.set_row_data(index, file);
            }
            return;
        }
    };
    if let Some((index, mut row)) = model.iter().enumerate().find(|(_, row)| row.id == item.id) {
        if item.kind == MediaKind::Pages {
            let index = usize::from(item.page - 1);
            if let Some(mut file) = row.page_files.row_data(index) {
                file.thumbnail = image;
                row.page_files.set_row_data(index, file);
            }
        } else if row.media == item.kind {
            row.thumbnail = image;
            if row.media == MediaKind::Pdf
                && let Some(pages) = pages
            {
                row.media_pages = i32::from(pages);
            }
            model.set_row_data(index, row);
        }
    } else {
        for row in model.iter() {
            if let Some((index, mut file)) = row
                .extra_attachments
                .iter()
                .enumerate()
                .find(|(_, file)| file.id == item.id)
            {
                file.thumbnail = image;
                row.extra_attachments.set_row_data(index, file);
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use slint::platform::{
        Platform, WindowAdapter,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    };

    use super::*;
    use crate::{ExtraChatFile, OutputFileItem, view::rows};

    struct TestPlatform;

    impl Platform for TestPlatform {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
        }
    }

    #[test]
    fn thumbnail_window_counts_renderable_turns_and_reaches_the_last_attachment() {
        slint::platform::set_platform(Box::new(TestPlatform)).unwrap();
        let ui = MainWindow::new().unwrap();
        let mut extras = vec![
            ExtraChatFile {
                kind: MediaKind::File,
                ..Default::default()
            };
            MAX_IMPORTED_FILES - 1
        ];
        extras.push(ExtraChatFile {
            id: "last-image".into(),
            kind: MediaKind::Image,
            ..Default::default()
        });
        let files = rows(extras);
        let outputs = rows(
            (0..7)
                .map(|index| OutputFileItem {
                    id: index.to_string().into(),
                    format: if index == 6 { "PDF" } else { "ZIP" }.into(),
                    ..Default::default()
                })
                .collect(),
        );
        let mut turns = vec![TimelineItem {
            id: "with-media".into(),
            extra_attachments: files.clone(),
            outputs: outputs.clone(),
            ..Default::default()
        }];
        turns.extend((0..9).map(|_| TimelineItem {
            extra_attachments: rows(vec![ExtraChatFile {
                kind: MediaKind::File,
                ..Default::default()
            }]),
            ..Default::default()
        }));
        ui.set_turns(rows(turns));
        let pdf = |format: &str| format == "PDF";
        let version = |job: &str, index: i32| {
            assert_eq!((job, index), ("with-media", 6));
            Some(vec!["fixture-version".into()])
        };

        let (_, first) = next_thumbnail(&ui, pdf, version).unwrap();
        assert!(
            matches!(first, Command::Preview { job, thumbnail: true, .. } if job == "last-image")
        );
        assert!(
            files
                .row_data(MAX_IMPORTED_FILES - 1)
                .unwrap()
                .thumbnail_requested
        );

        let (target, second) = next_thumbnail(&ui, pdf, version).unwrap();
        assert!(
            matches!(second, Command::PdfPreview { path, page: 1, thumbnail: true } if path == ["fixture-version"])
        );
        let pixel = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(1, 1);
        show_thumbnail(&ui, &target, Image::from_rgba8(pixel), Some(2));
        assert_eq!(outputs.row_data(6).unwrap().thumbnail.size().width, 1);
        assert!(next_thumbnail(&ui, pdf, version).is_none());
    }
}
