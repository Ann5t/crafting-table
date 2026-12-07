use std::{
    sync::{Arc, Mutex, mpsc},
    thread::{self, Scope},
    time::Duration,
};

use serde_json::{Value, json};

use crate::NodeClient;

const MAX_TEXT: usize = 256 * 1024;
const BATCH_INTERVAL: Duration = Duration::from_millis(100);
const SEND_TIMEOUT: Duration = Duration::from_millis(800);

#[derive(Default)]
pub(crate) struct Reply(Option<Pending>);

struct Pending {
    text: Arc<Mutex<String>>,
    changed: mpsc::SyncSender<()>,
}

impl Reply {
    pub(crate) fn start<'scope, 'env>(
        scope: &'scope Scope<'scope, 'env>,
        remote: &'env NodeClient,
        identity: &'env Value,
    ) -> Self {
        let text = Arc::new(Mutex::new(String::new()));
        let (changed, updates) = mpsc::sync_channel(1);
        let source = text.clone();
        scope.spawn(move || relay(remote, identity, &source, &updates));
        Self(Some(Pending { text, changed }))
    }

    pub(crate) fn enabled(&self) -> bool {
        self.0.is_some()
    }

    pub(crate) fn append(&self, text: &str) {
        self.update(text, false);
    }

    pub(crate) fn replace(&self, text: &str) {
        self.update(text, true);
    }

    fn update(&self, text: &str, replace: bool) {
        if let Some(pending) = &self.0
            && let Ok(mut current) = pending.text.lock()
        {
            if replace {
                current.clear();
            }
            let end = text.floor_char_boundary(MAX_TEXT - current.len());
            current.push_str(&text[..end]);
            let _ = pending.changed.try_send(());
        }
    }
}

fn relay(
    remote: &NodeClient,
    identity: &Value,
    source: &Mutex<String>,
    updates: &mpsc::Receiver<()>,
) {
    let mut sequence = 0u64;
    let mut sent = String::new();
    while updates.recv().is_ok() {
        let Ok(current) = source.lock().map(|text| text.clone()) else {
            break;
        };
        if current == sent {
            continue;
        }
        sequence += 1;
        let offset = (!sent.is_empty() && current.starts_with(&sent)).then_some(sent.len());
        let publish = |offset: Option<usize>| match remote
            .request_builder("POST", "reply")
            .timeout(SEND_TIMEOUT)
            .send_json(
                json!({"id":identity["id"],"lease":identity["lease"],"sequence":sequence,
                       "offset":offset,"text":&current[offset.unwrap_or(0)..]}),
            ) {
            Ok(response) => Some(response.status()),
            Err(ureq::Error::Status(status, _)) => Some(status),
            Err(ureq::Error::Transport(_)) => None,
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
