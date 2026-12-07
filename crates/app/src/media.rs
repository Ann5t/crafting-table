use crate::{Action, MainWindow, MediaKind, TimelineItem, worker::Command};
use slint::{Image, Model, SharedString};

#[derive(Clone)]
pub(crate) struct MediaItem {
    pub id: SharedString,
    pub kind: MediaKind,
    title: SharedString,
}

impl From<&TimelineItem> for MediaItem {
    fn from(row: &TimelineItem) -> Self {
        Self {
            id: row.id.clone(),
            kind: row.media,
            title: row.media_title.clone(),
        }
    }
}

impl MediaItem {
    fn request(&self, page: u16, thumbnail: bool, modern: bool) -> Command {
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
    pages: u16,
}

impl Gallery {
    pub(crate) fn open(ui: &MainWindow, id: &str) -> Option<Self> {
        let rows = ui.get_turns();
        let row = rows.iter().find(|row| row.id.as_str() == id)?;
        let pages = u16::try_from(row.media_pages).ok()?.max(1);
        let (items, position) = match row.media {
            MediaKind::None => return None,
            MediaKind::Image => {
                let items: Vec<_> = rows
                    .iter()
                    .filter(|row| row.media == MediaKind::Image)
                    .map(|row| MediaItem::from(&row))
                    .collect();
                let position = items.iter().position(|item| item.id.as_str() == id)? + 1;
                (items, position)
            }
            MediaKind::Pdf | MediaKind::Pages => (vec![MediaItem::from(&row)], 1),
        };
        Some(Self {
            items,
            position,
            pages,
        })
    }

    fn current(&self) -> &MediaItem {
        &self.items[if self.images() { self.position - 1 } else { 0 }]
    }

    fn images(&self) -> bool {
        self.items[0].kind == MediaKind::Image
    }

    fn count(&self) -> usize {
        if self.images() {
            self.items.len()
        } else {
            usize::from(self.pages)
        }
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

    pub(crate) fn request(&self, ui: &MainWindow, modern: bool) -> Command {
        ui.set_preview_title(self.current().title.clone());
        ui.set_preview_save_label(if self.current().kind == MediaKind::Pages {
            "保存当前页".into()
        } else {
            "保存原件".into()
        });
        ui.set_preview_position(self.position as i32);
        ui.set_preview_count(self.count() as i32);
        ui.set_preview_loading(true);
        ui.set_preview_error("".into());
        self.current().request(
            if self.images() {
                1
            } else {
                self.position as u16
            },
            false,
            modern,
        )
    }

    pub(crate) fn received(&mut self, ui: &MainWindow, image: Image, pages: Option<u16>) {
        if self.current().kind == MediaKind::Pdf
            && let Some(pages) = pages
        {
            self.pages = pages;
            ui.set_preview_count(i32::from(pages));
        }
        ui.set_preview_loading(false);
        ui.set_preview_image(image);
    }

    pub(crate) fn download(&self) -> (Action, SharedString, i32) {
        let action = if self.current().kind == MediaKind::Pages {
            Action::DownloadPage
        } else {
            Action::DownloadAttachment
        };
        (action, self.current().id.clone(), self.position as i32)
    }
}

pub(crate) fn next_thumbnail(ui: &MainWindow) -> Option<(MediaItem, Command)> {
    let model = ui.get_turns();
    let (index, mut row) = (0..model.row_count())
        .rev()
        .filter_map(|index| model.row_data(index).map(|row| (index, row)))
        .filter(|(_, row)| row.media != MediaKind::None)
        .take(8)
        .find(|(_, row)| !row.thumbnail_requested)?;
    row.thumbnail_requested = true;
    let item = MediaItem::from(&row);
    model.set_row_data(index, row);
    let command = item.request(1, true, true);
    Some((item, command))
}

pub(crate) fn show_thumbnail(ui: &MainWindow, item: &MediaItem, image: Image, pages: Option<u16>) {
    let model = ui.get_turns();
    if let Some((index, mut row)) = model
        .iter()
        .enumerate()
        .find(|(_, row)| row.id == item.id && row.media == item.kind)
    {
        row.thumbnail = image;
        row.thumbnail_requested = true;
        if row.media == MediaKind::Pdf
            && let Some(pages) = pages
        {
            row.media_pages = i32::from(pages);
        }
        model.set_row_data(index, row);
    }
}
