use std::{
    io::{self, Cursor},
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use image::{ImageDecoder, codecs::jpeg::JpegDecoder};
use serde::Deserialize;
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

use crate::{
    ExecutionWindow, MainWindow, SubagentRow,
    api::{Connection, Error},
    view::rows,
};

const MAX_JPEG: usize = 384 * 1024;
pub(crate) const MAX_BODY: u64 = (MAX_JPEG.div_ceil(3) * 4 + 32 * 1024) as u64;
const REFRESH: Duration = Duration::from_millis(550);
pub(crate) const MAX_AGENTS_BODY: u64 = 24 * (6 * 1024 * 6 + 1024);

#[derive(Deserialize)]
pub(crate) struct Snapshot {
    windows: Vec<Window>,
    selected: Option<String>,
    jpeg: Option<String>,
}

#[derive(Deserialize)]
struct Window {
    id: String,
    job: String,
    device: String,
    title: String,
    kind: String,
    action: String,
    status: String,
    revision: String,
    pointer: Option<Pointer>,
}

#[derive(Deserialize)]
struct Pointer {
    x: u16,
    y: u16,
}

impl Window {
    fn row(&self) -> ExecutionWindow {
        let kind = match self.kind.as_str() {
            "browser" => "后台浏览器",
            "isolated_desktop" => "独立 Windows 桌面",
            _ => "Windows 窗口",
        };
        let status = match self.status.as_str() {
            "running" => "执行中",
            "stopped" => "已停止",
            "done" => "已完成",
            "error" => "执行失败",
            _ => "等待执行端",
        };
        let action = match self.action.as_str() {
            "open" => "打开",
            "select" => "选择窗口",
            "click" => "点击",
            "scroll" => "滚动",
            "type" | "fill" => "输入",
            "key" => "按键",
            "download" => "下载",
            "screenshot" => "截图",
            _ => "读取",
        };
        ExecutionWindow {
            id: self.id.as_str().into(),
            job: self.job.as_str().into(),
            title: self.title.as_str().into(),
            summary: format!("{} · {status}", self.device).into(),
            detail: format!("{kind} · {} · {status} · {action}", self.device).into(),
            running: self.status == "running",
            has_pointer: self.pointer.is_some(),
            pointer_x: self
                .pointer
                .as_ref()
                .map_or(0., |pointer| f32::from(pointer.x.min(999)) / 999.),
            pointer_y: self
                .pointer
                .as_ref()
                .map_or(0., |pointer| f32::from(pointer.y.min(999)) / 999.),
        }
    }
}

struct Request {
    connection: Arc<Connection>,
    conversation: String,
    view: String,
    revision: String,
    generation: u64,
    agents: bool,
}

enum View {
    Windows(Windows),
    Agents(AgentList),
}

struct Windows {
    snapshot: Snapshot,
    picture: Option<SharedPixelBuffer<Rgba8Pixel>>,
}

#[derive(Deserialize)]
pub(crate) struct AgentList {
    agents: Vec<Agent>,
}

#[derive(Deserialize)]
struct Agent {
    id: String,
    title: String,
    status: String,
    result: String,
}

impl Agent {
    fn row(self) -> SubagentRow {
        let status = match self.status.as_str() {
            "running" => "执行中",
            "stopping" => "正在停止",
            "done" => "已完成",
            "stopped" => "已停止",
            "error" => "执行失败",
            _ => "执行中断",
        };
        SubagentRow {
            id: self.id.into(),
            title: self.title.into(),
            status: status.into(),
            result: self.result.into(),
            stoppable: self.status == "running",
        }
    }
}

impl Request {
    fn fetch(&self) -> Result<View, Error> {
        if self.agents {
            return self
                .connection
                .subagents(&self.conversation)
                .map(View::Agents);
        }
        let mut snapshot =
            self.connection
                .activity(&self.conversation, &self.view, &self.revision)?;
        let picture = snapshot.jpeg.take().map(|jpeg| decode(&jpeg)).transpose()?;
        Ok(View::Windows(Windows { snapshot, picture }))
    }
}

fn decode(jpeg: &str) -> Result<SharedPixelBuffer<Rgba8Pixel>, Error> {
    let invalid = "执行画面无法读取。";
    if jpeg.len() > MAX_JPEG.div_ceil(3) * 4 {
        return Err(invalid.into());
    }
    let bytes = STANDARD.decode(jpeg).map_err(|_| invalid)?;
    let decoder = JpegDecoder::new(Cursor::new(bytes)).map_err(|_| invalid)?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 || width > 2560 || height > 1440 {
        return Err(invalid.into());
    }
    let pixels = image::DynamicImage::from_decoder(decoder)
        .map_err(|_| invalid)?
        .into_rgba8();
    Ok(SharedPixelBuffer::clone_from_slice(
        pixels.as_raw(),
        width,
        height,
    ))
}

pub(crate) struct Viewer {
    pub(crate) connection: Option<Arc<Connection>>,
    send: mpsc::SyncSender<Request>,
    reports: mpsc::Receiver<(u64, String, Result<View, Error>)>,
    in_flight: bool,
    due: Instant,
    generation: u64,
    view: String,
    revision: String,
    windows: Vec<ExecutionWindow>,
    agents: Vec<SubagentRow>,
}

impl Viewer {
    pub(crate) fn start(wake: impl Fn() + Send + 'static) -> io::Result<Self> {
        let (send, requests) = mpsc::sync_channel::<Request>(1);
        let (report, reports) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("crafting-table-activity".into())
            .spawn(move || {
                while let Ok(request) = requests.recv() {
                    let result = request.fetch();
                    if report
                        .send((request.generation, request.conversation, result))
                        .is_err()
                    {
                        break;
                    }
                    wake();
                }
            })?;
        Ok(Self {
            connection: None,
            send,
            reports,
            in_flight: false,
            due: Instant::now(),
            generation: 0,
            view: String::new(),
            revision: String::new(),
            windows: Vec::new(),
            agents: Vec::new(),
        })
    }

    pub(crate) fn open(&mut self, ui: &MainWindow, agents: bool) {
        self.windows.clear();
        self.agents.clear();
        ui.set_activity_items(rows(Vec::new()));
        ui.set_subagent_items(rows(Vec::new()));
        ui.set_activity_agents_mode(agents);
        ui.set_activity_open(true);
        self.select(ui, "");
    }

    pub(crate) fn select(&mut self, ui: &MainWindow, view: &str) {
        self.generation = self.generation.wrapping_add(1);
        self.view = view.to_owned();
        self.revision.clear();
        self.due = Instant::now();
        ui.set_activity_selected(view.into());
        ui.set_activity_focused(ExecutionWindow::default());
        ui.set_activity_image(Image::default());
        ui.set_activity_message(
            if ui.get_activity_agents_mode() {
                "正在获取子代理…"
            } else {
                "正在获取执行画面…"
            }
            .into(),
        );
    }

    pub(crate) fn due(&self, ui: &MainWindow) -> Option<Instant> {
        (ui.get_activity_open() && !self.in_flight && self.connection.is_some()).then_some(self.due)
    }

    pub(crate) fn update(&mut self, ui: &MainWindow, conversation: &str) {
        if let Ok((generation, previous, result)) = self.reports.try_recv() {
            self.in_flight = false;
            if ui.get_activity_open() && previous == conversation && generation == self.generation {
                match result {
                    Ok(View::Windows(view)) => self.show(ui, view),
                    Ok(View::Agents(list)) => self.show_agents(ui, list),
                    Err(_) => {
                        ui.set_activity_message(
                            if ui.get_activity_agents_mode() {
                                "暂时无法获取子代理状态，正在重试。"
                            } else {
                                "暂时无法获取执行画面，正在重试。"
                            }
                            .into(),
                        );
                        self.due = Instant::now() + Duration::from_secs(2);
                    }
                }
            }
        }
        if !conversation.is_empty()
            && self
                .due(ui)
                .is_some_and(|deadline| Instant::now() >= deadline)
            && let Some(connection) = &self.connection
        {
            self.in_flight = self
                .send
                .try_send(Request {
                    connection: connection.clone(),
                    conversation: conversation.to_owned(),
                    view: self.view.clone(),
                    revision: self.revision.clone(),
                    generation: self.generation,
                    agents: ui.get_activity_agents_mode(),
                })
                .is_ok();
            self.due = Instant::now() + REFRESH;
        }
    }

    fn show_agents(&mut self, ui: &MainWindow, list: AgentList) {
        let agents = list.agents.into_iter().map(Agent::row).collect::<Vec<_>>();
        if self.agents != agents {
            self.agents = agents;
            ui.set_subagent_items(rows(self.agents.clone()));
        }
        ui.set_activity_message(
            if self.agents.is_empty() {
                "这段对话还没有委派子任务。"
            } else {
                ""
            }
            .into(),
        );
        self.due = Instant::now() + Duration::from_secs(1);
    }

    fn show(&mut self, ui: &MainWindow, view: Windows) {
        let selected = view.snapshot.selected.unwrap_or_default();
        let window = view
            .snapshot
            .windows
            .iter()
            .find(|window| window.id == selected);
        let items = view
            .snapshot
            .windows
            .iter()
            .map(Window::row)
            .collect::<Vec<_>>();
        if self.windows != items {
            self.windows = items;
            ui.set_activity_items(rows(self.windows.clone()));
        }
        self.revision = window
            .map(|window| window.revision.clone())
            .unwrap_or_default();
        if let Some(picture) = view.picture {
            ui.set_activity_image(Image::from_rgba8(picture));
        } else if self.view != selected || window.is_none() {
            ui.set_activity_image(Image::default());
        }
        self.view = selected;
        ui.set_activity_selected(self.view.as_str().into());
        ui.set_activity_focused(window.map_or_else(ExecutionWindow::default, Window::row));
        ui.set_activity_message(
            if window.is_some() {
                ""
            } else {
                "还没有执行画面。"
            }
            .into(),
        );
        let refresh = if self.windows.iter().any(|window| window.running) {
            REFRESH
        } else {
            Duration::from_secs(1)
        };
        self.due = Instant::now() + refresh;
    }
}
