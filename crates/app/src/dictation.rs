mod capture;
mod sensevoice;

use crate::drafts::Location;
use crate::{DictationStage, MainWindow};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};

const RUNNING: u8 = 0;
const STOP: u8 = 1;
const CANCEL: u8 = 2;

#[derive(Default)]
struct Control(AtomicU8);

impl Control {
    fn recording(&self) -> bool {
        self.0.load(Ordering::Relaxed) == RUNNING
    }

    fn stopped(&self) {
        let _ = self
            .0
            .compare_exchange(RUNNING, STOP, Ordering::Relaxed, Ordering::Relaxed);
    }

    fn cancel(&self) {
        self.0.store(CANCEL, Ordering::Relaxed);
    }

    fn cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed) == CANCEL
    }
}

#[derive(Clone, Copy)]
enum Task {
    Record,
    Download,
}

enum Outcome {
    NeedsDownload,
    Ready,
    Transcript(String),
    Cancelled,
}

enum Event {
    Progress(DictationStage, String),
    Finished(Result<Outcome, String>),
}

struct Active {
    control: Arc<Control>,
    origin: Location,
    thread: JoinHandle<()>,
}

struct Dictation {
    root: PathBuf,
    active: Option<Active>,
    send: mpsc::Sender<Event>,
    events: mpsc::Receiver<Event>,
}

pub(crate) struct DictationGuard(Rc<RefCell<Dictation>>);

impl Drop for DictationGuard {
    fn drop(&mut self) {
        if let Some(active) = self.0.borrow_mut().active.take() {
            active.control.cancel();
            let _ = active.thread.join();
        }
    }
}

impl Dictation {
    fn start(&mut self, ui: &MainWindow, origin: Location, task: Task) {
        if self.active.is_some() || !ui.get_showing_composer() || ui.get_busy() {
            return;
        }
        let control = Arc::new(Control::default());
        let worker_control = control.clone();
        let root = self.root.clone();
        let channel = self.send.clone();
        let weak = ui.as_weak();
        let join = thread::Builder::new()
            .name("crafting-table-dictation".into())
            .spawn(move || {
                let report = |event| {
                    if channel.send(event).is_ok() {
                        let _ = weak.upgrade_in_event_loop(|ui| ui.invoke_dictation_ready());
                    }
                };
                let result = match task {
                    Task::Download => sensevoice::prepare(&root, &worker_control, |status| {
                        report(Event::Progress(DictationStage::Downloading, status));
                    })
                    .map(|()| Outcome::Ready),
                    Task::Record => record(&root, &worker_control, report),
                };
                report(Event::Finished(result));
            });
        match join {
            Ok(thread) => {
                self.active = Some(Active {
                    control,
                    origin,
                    thread,
                });
                match task {
                    Task::Record => show(ui, DictationStage::Starting, "正在准备语音输入…", false),
                    Task::Download => show(ui, DictationStage::Downloading, "正在准备下载…", false),
                }
            }
            Err(_) => show(ui, DictationStage::Idle, "无法启动语音输入。", true),
        }
    }

    fn receive(&mut self, ui: &MainWindow, current: Option<Location>) -> Option<String> {
        let mut transcript = None;
        while let Ok(event) = self.events.try_recv() {
            let relevant = self.active.as_ref().is_some_and(|active| {
                !active.control.cancelled()
                    && current.as_ref() == Some(&active.origin)
                    && ui.get_showing_composer()
            });
            match event {
                Event::Progress(stage, status) if relevant => show(ui, stage, &status, false),
                Event::Progress(..) => {}
                Event::Finished(result) => {
                    self.active = None;
                    if !relevant {
                        show(ui, DictationStage::Idle, "", false);
                        continue;
                    }
                    match result {
                        Ok(Outcome::NeedsDownload) => show(
                            ui,
                            DictationStage::Setup,
                            "首次使用需下载约 270 MB 的本机语音模型和运行组件。",
                            false,
                        ),
                        Ok(Outcome::Ready) => show(
                            ui,
                            DictationStage::Idle,
                            "语音已就绪，点麦克风开始。",
                            false,
                        ),
                        Ok(Outcome::Cancelled) => show(ui, DictationStage::Idle, "", false),
                        Ok(Outcome::Transcript(text)) => {
                            show(ui, DictationStage::Idle, "", false);
                            transcript = Some(text);
                        }
                        Err(error) => show(ui, DictationStage::Idle, &error, true),
                    }
                }
            }
        }
        transcript
    }
}

pub(crate) fn bind(
    ui: &MainWindow,
    current: impl Fn() -> Option<Location> + 'static,
) -> Option<DictationGuard> {
    let root = PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
        .join("Crafting Table")
        .join("speech")
        .join("sensevoice-int8");
    let (send, events) = mpsc::channel();
    let state = Rc::new(RefCell::new(Dictation {
        root,
        active: None,
        send,
        events,
    }));
    let current = Rc::new(current);
    ui.set_dictation_available(true);
    ui.on_dictation_toggle({
        let state = state.clone();
        let current = current.clone();
        let weak = ui.as_weak();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            match ui.get_dictation_stage() {
                DictationStage::Idle => {
                    if let Some(origin) = current() {
                        state.borrow_mut().start(&ui, origin, Task::Record);
                    }
                }
                DictationStage::Setup => ui.invoke_dictation_cancel(),
                DictationStage::Recording => {
                    if let Some(active) = &state.borrow().active {
                        active.control.stopped();
                    }
                    show(&ui, DictationStage::Transcribing, "正在本机转写…", false);
                }
                _ => {}
            }
        }
    });
    ui.on_dictation_download({
        let state = state.clone();
        let current = current.clone();
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade()
                && ui.get_dictation_stage() == DictationStage::Setup
                && let Some(origin) = current()
            {
                state.borrow_mut().start(&ui, origin, Task::Download);
            }
        }
    });
    ui.on_dictation_cancel({
        let state = state.clone();
        let weak = ui.as_weak();
        move || {
            if let Some(active) = &state.borrow().active {
                active.control.cancel();
            }
            if let Some(ui) = weak.upgrade() {
                show(&ui, DictationStage::Idle, "", false);
            }
        }
    });
    ui.on_dictation_ready({
        let state = state.clone();
        let weak = ui.as_weak();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let transcript = state.borrow_mut().receive(&ui, current());
            if let Some(text) = transcript {
                let draft = append_transcript(ui.get_draft().as_str(), &text);
                ui.set_draft(draft.clone().into());
                ui.invoke_draft_edited(draft.into());
            }
        }
    });
    Some(DictationGuard(state))
}

fn show(ui: &MainWindow, stage: DictationStage, text: &str, error: bool) {
    ui.set_dictation_stage(stage);
    ui.set_dictation_status(text.into());
    ui.set_dictation_error(error);
}

fn append_transcript(draft: &str, text: &str) -> String {
    let mut combined = String::with_capacity(draft.len() + text.len() + 1);
    combined.push_str(draft);
    if !draft.is_empty() && !draft.ends_with(char::is_whitespace) {
        combined.push('\n');
    }
    combined.push_str(text);
    combined
}

fn record(
    root: &std::path::Path,
    control: &Control,
    report: impl Fn(Event),
) -> Result<Outcome, String> {
    let ready = sensevoice::verified(root, control);
    if control.cancelled() {
        return Ok(Outcome::Cancelled);
    }
    if !ready {
        return Ok(Outcome::NeedsDownload);
    }
    let Some(audio) = capture::record(control, || {
        report(Event::Progress(
            DictationStage::Recording,
            "录音中 · 最长 30 秒".to_owned(),
        ));
    })?
    else {
        return Ok(Outcome::Cancelled);
    };
    report(Event::Progress(
        DictationStage::Transcribing,
        "正在本机转写…".to_owned(),
    ));
    sensevoice::transcribe(root, &audio, control).map(Outcome::Transcript)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictation_keeps_every_character_of_the_existing_draft() {
        assert_eq!(
            append_transcript("已有文字", "继续记录。"),
            "已有文字\n继续记录。"
        );
        assert_eq!(
            append_transcript("已有空格 ", "继续记录。"),
            "已有空格 继续记录。"
        );
        assert_eq!(append_transcript("", "继续记录。"), "继续记录。");
    }

    #[test]
    fn finishing_a_recording_cannot_override_cancellation() {
        let control = Control::default();
        assert!(control.recording());
        control.stopped();
        assert!(!control.recording() && !control.cancelled());
        control.cancel();
        control.stopped();
        assert!(control.cancelled());
    }
}
