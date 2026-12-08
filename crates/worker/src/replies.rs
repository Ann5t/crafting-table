use std::{
    sync::{Arc, Mutex, mpsc},
    thread::{self, Scope},
    time::Duration,
};

use serde_json::{Value, json};
use tokio::sync::watch;

use crate::NodeClient;

const MAX_TEXT: usize = 256 * 1024;
const MAX_REASONING: usize = 8 * 1024;
const BATCH_INTERVAL: Duration = Duration::from_millis(100);
const SEND_TIMEOUT: Duration = Duration::from_millis(800);

#[derive(Default)]
pub(crate) struct Reply {
    pending: Option<Pending>,
    stop: Option<watch::Receiver<bool>>,
}

struct Pending {
    progress: Arc<Mutex<Progress>>,
    changed: mpsc::SyncSender<()>,
    reasoning: bool,
}

#[derive(Clone, Default, PartialEq, Eq)]
struct Progress {
    text: String,
    thinking: bool,
}

impl Reply {
    pub(crate) fn start<'scope, 'env>(
        scope: &'scope Scope<'scope, 'env>,
        remote: &'env NodeClient,
        identity: &'env Value,
        reasoning: bool,
    ) -> Self {
        let progress = Arc::new(Mutex::new(Progress::default()));
        let (changed, updates) = mpsc::sync_channel(1);
        let source = progress.clone();
        scope.spawn(move || relay(remote, identity, &source, &updates));
        Self {
            pending: Some(Pending {
                progress,
                changed,
                reasoning,
            }),
            stop: None,
        }
    }

    pub(crate) fn watch_stop(&mut self, stop: watch::Receiver<bool>) {
        self.stop = Some(stop);
    }

    pub(crate) fn stop_signal(&self) -> Option<watch::Receiver<bool>> {
        self.stop.clone()
    }

    pub(crate) fn stopped(&self) -> bool {
        self.stop.as_ref().is_some_and(|stop| *stop.borrow())
    }

    pub(crate) fn enabled(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn reasoning_enabled(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|pending| pending.reasoning)
    }

    pub(crate) fn append(&self, text: &str) {
        if !text.is_empty() {
            self.update(text, false);
        }
    }

    pub(crate) fn replace(&self, text: &str) {
        self.update(text, true);
    }

    pub(crate) fn thinking(&self, text: &str) {
        if let Some(pending) = &self.pending
            && let Ok(mut current) = pending.progress.lock()
            && (current.thinking || current.text.is_empty())
        {
            current.thinking = true;
            let start = text.ceil_char_boundary(text.len().saturating_sub(MAX_REASONING));
            let trim = (current.text.len() + text.len() - start).saturating_sub(MAX_REASONING);
            let trim = current.text.ceil_char_boundary(trim);
            current.text.drain(..trim);
            current.text.push_str(&text[start..]);
            let _ = pending.changed.try_send(());
        }
    }

    fn update(&self, text: &str, replace: bool) {
        if let Some(pending) = &self.pending
            && let Ok(mut current) = pending.progress.lock()
        {
            if replace || current.thinking {
                current.text.clear();
            }
            let end = text.floor_char_boundary(MAX_TEXT - current.text.len());
            current.text.push_str(&text[..end]);
            current.thinking = false;
            let _ = pending.changed.try_send(());
        }
    }
}

fn relay(
    remote: &NodeClient,
    identity: &Value,
    source: &Mutex<Progress>,
    updates: &mpsc::Receiver<()>,
) {
    let mut sequence = 0u64;
    let mut sent = Progress::default();
    while updates.recv().is_ok() {
        let Ok(current) = source.lock().map(|progress| progress.clone()) else {
            break;
        };
        if current == sent {
            continue;
        }
        sequence += 1;
        let offset = (current.thinking == sent.thinking
            && !sent.text.is_empty()
            && current.text.starts_with(&sent.text))
        .then_some(sent.text.len());
        let publish = |offset: Option<usize>| {
            let chunk = &current.text[offset.unwrap_or(0)..];
            let mut payload = json!({"id":identity["id"],"lease":identity["lease"],
                                    "sequence":sequence,"offset":offset,"text":""});
            payload[if current.thinking {
                "reasoning"
            } else {
                "text"
            }] = json!(chunk);
            match remote
                .request_builder("POST", "reply")
                .timeout(SEND_TIMEOUT)
                .send_json(payload)
            {
                Ok(response) => Some(response.status()),
                Err(ureq::Error::Status(status, _)) => Some(status),
                Err(ureq::Error::Transport(_)) => None,
            }
        };
        let result = match publish(offset) {
            Some(409) if offset.is_some() => publish(None),
            outcome => outcome,
        };
        if result.is_some_and(|status| (200..300).contains(&status)) {
            sent = current;
        }
        // Keep just one wake-up queued while tokens are arriving.
        thread::sleep(BATCH_INTERVAL);
    }
}
