use std::{
    collections::HashMap,
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};

use serde::Deserialize;
use slint::{Model, SharedString};

use crate::{
    MainWindow,
    api::{Connection, State},
};

const MAX_TEXT: usize = 256 * 1024;
const MAX_REASONING: usize = 8 * 1024;

#[derive(Deserialize)]
pub(crate) struct Updates {
    cursor: String,
    reset: bool,
    refresh: bool,
    changes: Vec<Change>,
}

#[derive(Deserialize)]
struct Change {
    id: String,
    offset: Option<usize>,
    text: String,
    reasoning: Option<String>,
}

struct Progress {
    text: String,
    thinking: bool,
}

pub(crate) struct Replies {
    wake: Arc<dyn Fn() + Send + Sync>,
    reader: Option<(mpsc::Sender<()>, mpsc::Receiver<Updates>)>,
    active: HashMap<String, Progress>,
}

impl Replies {
    pub(crate) fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            wake: Arc::new(wake),
            reader: None,
            active: HashMap::new(),
        }
    }

    pub(crate) fn connect(&mut self, connection: Option<Arc<Connection>>) {
        self.reader = None;
        self.active.clear();
        let Some(connection) = connection else { return };
        let (stop, stopped) = mpsc::channel();
        let (send, receive) = mpsc::sync_channel(1);
        let wake = self.wake.clone();
        if thread::Builder::new()
            .name("crafting-table-replies".into())
            .spawn(move || listen(&connection, &stopped, &send, &*wake))
            .is_ok()
        {
            self.reader = Some((stop, receive));
        }
    }

    pub(crate) fn receive(&mut self, state: &State, ui: &MainWindow) -> bool {
        let Some((_, reader)) = &self.reader else {
            return false;
        };
        let mut refresh = false;
        let mut changed = false;
        for update in reader.try_iter().take(16) {
            refresh |= update.refresh;
            changed |= update.reset || !update.changes.is_empty();
            if update.reset {
                self.active.clear();
            }
            for change in update.changes {
                let thinking = change.reasoning.is_some();
                let chunk = change.reasoning.unwrap_or(change.text);
                let limit = if thinking { MAX_REASONING } else { MAX_TEXT };
                match change.offset {
                    Some(offset) => {
                        if let Some(progress) = self.active.get_mut(&change.id)
                            && progress.thinking == thinking
                            && progress.text.len() == offset
                            && chunk.len() <= limit - offset
                        {
                            progress.text.push_str(&chunk);
                        }
                    }
                    None => {
                        if chunk.len() <= limit && (thinking || !chunk.is_empty()) {
                            self.active.insert(
                                change.id,
                                Progress {
                                    text: chunk,
                                    thinking,
                                },
                            );
                        } else {
                            self.active.remove(&change.id);
                        }
                    }
                }
            }
        }
        if changed {
            self.prune(state);
            self.render(ui);
        }
        refresh
    }

    pub(crate) fn prune(&mut self, state: &State) {
        self.active.retain(|id, _| {
            !state
                .jobs
                .iter()
                .any(|job| job.id == *id && !matches!(job.status.as_str(), "queued" | "running"))
        });
    }

    pub(crate) fn render(&self, ui: &MainWindow) {
        let turns = ui.get_turns();
        for (index, mut turn) in turns.iter().enumerate() {
            let progress = self.active.get(turn.id.as_str());
            let thinking = progress.is_some_and(|progress| progress.thinking);
            let text = progress.map_or("", |progress| progress.text.as_str());
            let live = if thinking { "" } else { text };
            let preview = if thinking {
                let text = text.trim();
                let start = text
                    .char_indices()
                    .rev()
                    .nth(119)
                    .map_or(0, |(index, _)| index);
                &text[start..]
            } else {
                ""
            };
            if turn.live_reply.as_str() != live
                || turn.thinking != thinking
                || turn.reasoning_preview.as_str() != preview
            {
                if turn.live_reply.as_str() != live {
                    turn.live_blocks = crate::rich_chat::render(live, Some(&turn.live_blocks));
                    turn.live_reply = SharedString::from(live);
                }
                turn.thinking = thinking;
                turn.reasoning_preview = SharedString::from(preview);
                turns.set_row_data(index, turn);
            }
        }
    }
}

fn listen(
    connection: &Connection,
    stopped: &mpsc::Receiver<()>,
    send: &mpsc::SyncSender<Updates>,
    wake: &dyn Fn(),
) {
    let mut cursor = None;
    while stopped.try_recv() == Err(mpsc::TryRecvError::Empty) {
        match connection.replies(cursor.as_deref()) {
            Ok(update) => {
                if update.reset || update.refresh || !update.changes.is_empty() {
                    cursor = Some(update.cursor.clone());
                    if send.send(update).is_err() {
                        break;
                    }
                    wake();
                } else {
                    cursor = Some(update.cursor);
                }
            }
            Err(error) if error.unauthorized() => break,
            Err(_) => {
                cursor = None;
                if stopped.recv_timeout(Duration::from_secs(2))
                    != Err(mpsc::RecvTimeoutError::Timeout)
                {
                    break;
                }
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
    use crate::{TimelineItem, view::rows};

    struct TestPlatform;

    impl Platform for TestPlatform {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
        }
    }

    #[test]
    fn thinking_and_live_text_update_the_same_visible_message() {
        slint::platform::set_platform(Box::new(TestPlatform)).unwrap();
        let ui = MainWindow::new().unwrap();
        let turns = rows(vec![TimelineItem {
            id: "job".into(),
            ..Default::default()
        }]);
        ui.set_turns(turns.clone());
        let mut replies = Replies::new(|| {});
        let (stop, _stopped) = mpsc::channel();
        let (send, receive) = mpsc::channel();
        replies.reader = Some((stop, receive));
        let state = State::default();
        for (offset, text, reasoning, preview, expected) in [
            (None, "", Some("先想"), "先想", ""),
            (Some(6), "", Some("第二步"), "先想第二步", ""),
            (None, "一段", None, "", "一段"),
            (Some(6), "和二段", None, "", "一段和二段"),
        ] {
            send.send(Updates {
                cursor: String::new(),
                reset: false,
                refresh: false,
                changes: vec![Change {
                    id: "job".into(),
                    offset,
                    text: text.into(),
                    reasoning: reasoning.map(str::to_owned),
                }],
            })
            .unwrap();
            assert!(!replies.receive(&state, &ui));
            let turn = turns.row_data(0).unwrap();
            assert_eq!(turn.thinking, reasoning.is_some());
            assert_eq!(turn.reasoning_preview, preview);
            assert_eq!(turn.live_reply, expected);
        }
        send.send(Updates {
            cursor: String::new(),
            reset: false,
            refresh: true,
            changes: Vec::new(),
        })
        .unwrap();
        assert!(replies.receive(&state, &ui));

        let changes = (0..40)
            .map(|index| Change {
                id: format!("independent-{index}"),
                offset: None,
                text: format!("回复 {index}"),
                reasoning: None,
            })
            .collect();
        send.send(Updates {
            cursor: String::new(),
            reset: false,
            refresh: false,
            changes,
        })
        .unwrap();
        replies.receive(&state, &ui);
        assert_eq!(turns.row_data(0).unwrap().live_reply, "一段和二段");
        assert_eq!(replies.active.len(), 41);
    }
}
