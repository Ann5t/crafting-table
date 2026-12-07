use std::{
    collections::VecDeque,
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

const MAX_ACTIVE: usize = 32;
const MAX_TEXT: usize = 256 * 1024;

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
}

pub(crate) struct Replies {
    wake: Arc<dyn Fn() + Send + Sync>,
    reader: Option<(mpsc::Sender<()>, mpsc::Receiver<Updates>)>,
    text: VecDeque<(String, String)>,
}

impl Replies {
    pub(crate) fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            wake: Arc::new(wake),
            reader: None,
            text: VecDeque::new(),
        }
    }

    pub(crate) fn connect(&mut self, connection: Option<Arc<Connection>>) {
        self.reader = None;
        self.text.clear();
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
                self.text.clear();
            }
            for change in update.changes {
                match change.offset {
                    Some(offset) => {
                        if let Some((_, text)) =
                            self.text.iter_mut().find(|(id, _)| id == &change.id)
                            && text.len() == offset
                            && change.text.len() <= MAX_TEXT - text.len()
                        {
                            text.push_str(&change.text);
                        }
                    }
                    None => {
                        self.text.retain(|(id, _)| id != &change.id);
                        if !change.text.is_empty() && change.text.len() <= MAX_TEXT {
                            if self.text.len() == MAX_ACTIVE {
                                self.text.pop_front();
                            }
                            self.text.push_back((change.id, change.text));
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
        self.text.retain(|(id, _)| {
            !state
                .jobs
                .iter()
                .any(|job| job.id == *id && !matches!(job.status.as_str(), "queued" | "running"))
        });
    }

    pub(crate) fn render(&self, ui: &MainWindow) {
        let turns = ui.get_turns();
        for (index, mut turn) in turns.iter().enumerate() {
            let live = self
                .text
                .iter()
                .find(|(id, _)| id == turn.id.as_str())
                .map_or("", |(_, text)| text.as_str());
            if turn.live_reply.as_str() != live {
                turn.live_reply = SharedString::from(live);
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
    fn live_text_updates_the_same_visible_message() {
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
        for (offset, text, expected) in [(None, "一段", "一段"), (Some(6), "和二段", "一段和二段")]
        {
            send.send(Updates {
                cursor: String::new(),
                reset: false,
                refresh: false,
                changes: vec![Change {
                    id: "job".into(),
                    offset,
                    text: text.into(),
                }],
            })
            .unwrap();
            assert!(!replies.receive(&state, &ui));
            assert_eq!(turns.row_data(0).unwrap().live_reply, expected);
        }
        send.send(Updates {
            cursor: String::new(),
            reset: false,
            refresh: true,
            changes: Vec::new(),
        })
        .unwrap();
        assert!(replies.receive(&state, &ui));
    }
}
