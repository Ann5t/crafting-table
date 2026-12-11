use std::collections::BTreeMap;
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::api::ReferenceInput;
use crate::worker::{DraftAttachment, Submission};
use crate::{LocalRecord, Platform};

const SAVE_DELAY: Duration = Duration::from_millis(300);

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Location {
    pub scope: String,
    pub project: String,
    pub conversation: String,
}

impl Location {
    fn same_chat(&self, other: &Self) -> bool {
        self.scope == other.scope
            && self.conversation == other.conversation
            && (!self.conversation.is_empty() || self.project == other.project)
    }
}

pub(crate) struct DraftReference {
    pub input: ReferenceInput,
    pub title: String,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ChatChoices {
    pub target: Option<String>,
    pub provider: String,
    pub model: String,
    pub automatic_model: bool,
    pub effort: String,
}

/// Attachments and unsubmitted work stay available while the app is open.
#[derive(Default)]
pub(crate) struct ComposerDraft {
    pub attachments: Vec<DraftAttachment>,
    pub references: Vec<DraftReference>,
    pub workspace_id: Option<String>,
    pub manage_files: bool,
    pub pending: Option<Submission>,
}

impl ComposerDraft {
    fn is_empty(&self) -> bool {
        self.attachments.is_empty()
            && self.references.is_empty()
            && self.workspace_id.is_none()
            && !self.manage_files
            && self.pending.is_none()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Attempt {
    pub id: String,
    pub retry_key: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    location: Location,
    text: String,
    attempt: Option<Attempt>,
}

#[derive(Clone, Serialize, Deserialize)]
struct SavedChoices {
    location: Location,
    choices: ChatChoices,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Book {
    drafts: Vec<Entry>,
    choices: Vec<SavedChoices>,
    preferred_devices: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StoredBook {
    Current(Book),
    DraftsOnly(Vec<Entry>),
}

impl StoredBook {
    fn into_book(self) -> Book {
        match self {
            Self::Current(book) => book,
            Self::DraftsOnly(drafts) => Book {
                drafts,
                ..Book::default()
            },
        }
    }
}

impl Book {
    fn entry(&self, location: &Location) -> Option<&Entry> {
        self.drafts
            .iter()
            .find(|entry| entry.location.same_chat(location))
    }

    fn edit(&mut self, location: Location, text: &str) -> bool {
        let previous = self
            .drafts
            .iter()
            .position(|entry| entry.location.same_chat(&location));
        if previous.is_some_and(|index| self.drafts[index].text == text) {
            return false;
        }
        if let Some(index) = previous {
            self.drafts.remove(index);
        }
        if !text.is_empty() {
            self.drafts.push(Entry {
                location,
                text: text.to_owned(),
                attempt: None,
            });
        }
        previous.is_some() || !text.is_empty()
    }

    fn acknowledge(&mut self, scope: &str, delivered: impl Fn(&str) -> bool) -> bool {
        let previous = self.drafts.len();
        self.drafts.retain(|entry| {
            entry.location.scope != scope
                || !entry
                    .attempt
                    .as_ref()
                    .is_some_and(|attempt| delivered(&attempt.id))
        });
        self.drafts.len() != previous
    }
}

type WriteRequest = (u64, Arc<Book>);

enum Report {
    Loaded(Result<Book, String>),
    Saved(u64, bool),
}

pub(crate) struct Drafts {
    book: Arc<Book>,
    composers: Vec<(Location, ComposerDraft)>,
    revision: u64,
    queued: u64,
    saved: u64,
    settled: u64,
    due: Option<Instant>,
    available: bool,
    failed: bool,
    wake: Option<mpsc::SyncSender<WriteRequest>>,
    results: mpsc::Receiver<Report>,
    thread: Option<JoinHandle<()>>,
}

impl Drafts {
    pub fn start(
        platform: Arc<dyn Platform>,
        notify: impl Fn() + Send + 'static,
    ) -> std::io::Result<Self> {
        let (wake, pending) = mpsc::sync_channel::<WriteRequest>(1);
        let (result, results) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("crafting-table-drafts".into())
            .spawn(move || {
                let loaded = platform.load_local(LocalRecord::Drafts).and_then(|stored| {
                    stored.map_or_else(
                        || Ok(Book::default()),
                        |bytes| {
                            serde_json::from_slice::<StoredBook>(&bytes)
                                .map(StoredBook::into_book)
                                .map_err(|_| "无法读取草稿。".into())
                        },
                    )
                });
                let available = loaded.is_ok();
                if result.send(Report::Loaded(loaded)).is_err() {
                    return;
                }
                notify();
                if !available {
                    return;
                }
                for (revision, book) in pending {
                    let saved = serde_json::to_vec(&*book).ok().is_some_and(|data| {
                        let data = Zeroizing::new(data);
                        platform.store_local(LocalRecord::Drafts, &data).is_ok()
                    });
                    if result.send(Report::Saved(revision, saved)).is_err() {
                        break;
                    }
                    notify();
                }
            })?;
        Ok(Self {
            book: Arc::default(),
            composers: Vec::new(),
            revision: 0,
            queued: 0,
            saved: 0,
            settled: 0,
            due: None,
            available: false,
            failed: false,
            wake: Some(wake),
            results,
            thread: Some(thread),
        })
    }

    /// Returns true once the local profile can be loaded by the session.
    pub fn receive(&mut self) -> bool {
        let mut loaded = false;
        while let Ok(report) = self.results.try_recv() {
            match report {
                Report::Loaded(result) => {
                    self.available = result.is_ok();
                    self.failed = !self.available;
                    if let Ok(book) = result {
                        self.book = Arc::new(book);
                    }
                    loaded = true;
                }
                Report::Saved(revision, ok) => {
                    self.settled = revision;
                    if ok {
                        self.saved = revision;
                    }
                    self.failed = !ok;
                }
            }
        }
        loaded
    }

    pub fn due(&self) -> Option<Instant> {
        self.due
    }

    pub fn flush_due(&mut self) {
        if self.due.is_some_and(|at| Instant::now() >= at) {
            self.flush();
        }
    }

    pub fn flush(&mut self) {
        let Some(wake) = self
            .wake
            .as_ref()
            .filter(|_| self.available && self.queued < self.revision)
        else {
            self.due = None;
            return;
        };
        match wake.try_send((self.revision, self.book.clone())) {
            Ok(()) => {
                self.queued = self.revision;
                self.due = None;
            }
            Err(mpsc::TrySendError::Full(_)) => {
                self.due = Some(Instant::now() + SAVE_DELAY);
            }
            Err(mpsc::TrySendError::Disconnected(_)) => {
                self.due = None;
                self.available = false;
                self.failed = true;
            }
        }
    }

    pub fn edit(&mut self, location: Location, text: &str) {
        if Arc::make_mut(&mut self.book).edit(location, text) {
            self.changed();
        }
    }

    pub fn chat_choices(&self, location: &Location) -> ChatChoices {
        self.book
            .choices
            .iter()
            .find(|saved| saved.location.same_chat(location))
            .map_or_else(ChatChoices::default, |saved| saved.choices.clone())
    }

    pub fn set_chat_choices(&mut self, location: Location, choices: ChatChoices) {
        if self.chat_choices(&location) == choices {
            return;
        }
        let saved = &mut Arc::make_mut(&mut self.book).choices;
        saved.retain(|entry| !entry.location.same_chat(&location));
        if choices != ChatChoices::default() {
            saved.push(SavedChoices { location, choices });
        }
        self.changed();
    }

    pub fn bind_new_conversation(&mut self, location: &Location, conversation: &str) {
        if location.conversation.is_empty() && !conversation.is_empty() {
            let choices = self.chat_choices(location);
            self.set_chat_choices(
                Location {
                    conversation: conversation.to_owned(),
                    ..location.clone()
                },
                choices,
            );
            self.set_chat_choices(location.clone(), ChatChoices::default());
        }
    }

    pub fn preferred_device(&self, scope: &str) -> Option<&str> {
        self.book.preferred_devices.get(scope).map(String::as_str)
    }

    pub fn set_preferred_device(&mut self, scope: &str, device: Option<&str>) {
        if self.preferred_device(scope) == device {
            return;
        }
        let devices = &mut Arc::make_mut(&mut self.book).preferred_devices;
        if let Some(device) = device {
            devices.insert(scope.to_owned(), device.to_owned());
        } else {
            devices.remove(scope);
        }
        self.changed();
    }

    pub fn stash_composer(&mut self, location: Location, draft: ComposerDraft) {
        let _ = self.take_composer(&location);
        if !draft.is_empty() || !self.text(&location).is_empty() {
            self.composers.push((location, draft));
        }
    }

    pub fn take_composer(&mut self, location: &Location) -> Option<ComposerDraft> {
        let index = self
            .composers
            .iter()
            .position(|(saved, _)| saved.same_chat(location))?;
        Some(self.composers.remove(index).1)
    }

    pub fn acknowledge<'a>(&mut self, scope: &str, delivered: impl Fn(&str) -> Option<&'a str>) {
        let started: Vec<_> = self
            .book
            .drafts
            .iter()
            .filter_map(|entry| {
                if entry.location.scope != scope || !entry.location.conversation.is_empty() {
                    return None;
                }
                Some((
                    entry.location.clone(),
                    delivered(&entry.attempt.as_ref()?.id)?,
                ))
            })
            .collect();
        for (location, conversation) in started {
            self.bind_new_conversation(&location, conversation);
        }
        if Arc::make_mut(&mut self.book).acknowledge(scope, |id| delivered(id).is_some()) {
            self.changed();
        }
        self.composers.retain(|(location, draft)| {
            location.scope != scope
                || !draft
                    .pending
                    .as_ref()
                    .is_some_and(|pending| delivered(&pending.id).is_some())
        });
    }

    pub fn mark_attempt(&mut self, location: &Location, attempt: Attempt) -> Option<u64> {
        let entry = Arc::make_mut(&mut self.book)
            .drafts
            .iter_mut()
            .find(|entry| entry.location.same_chat(location))?;
        if entry.attempt.as_ref() != Some(&attempt) {
            entry.attempt = Some(attempt);
            self.changed();
            self.flush();
        }
        self.awaiting(self.revision).then_some(self.revision)
    }

    pub fn clear_attempt(&mut self, location: &Location) {
        if let Some(entry) = Arc::make_mut(&mut self.book)
            .drafts
            .iter_mut()
            .find(|entry| entry.location.same_chat(location))
            && entry.attempt.take().is_some()
        {
            self.changed();
        }
    }

    pub fn awaiting(&self, revision: u64) -> bool {
        self.available && self.settled < revision
    }

    pub fn retry_id(&self, location: &Location, key: &str) -> Option<&str> {
        let attempt = self.book.entry(location)?.attempt.as_ref()?;
        (attempt.retry_key.as_deref() == Some(key)).then_some(attempt.id.as_str())
    }

    pub fn text(&self, location: &Location) -> &str {
        self.book
            .entry(location)
            .map_or("", |entry| entry.text.as_str())
    }

    pub fn most_recent(&self, scope: &str, valid: impl Fn(&Location) -> bool) -> Option<Location> {
        self.composers
            .iter()
            .rev()
            .map(|(location, _)| location)
            .chain(self.book.drafts.iter().rev().map(|entry| &entry.location))
            .find(|location| location.scope == scope && valid(location))
            .cloned()
    }

    pub fn status(&self, errors_only: bool) -> &'static str {
        if self.failed {
            "草稿暂未保存到本机"
        } else if errors_only {
            ""
        } else if self.revision > self.saved {
            "正在保存草稿…"
        } else {
            "草稿已保存在此设备"
        }
    }

    fn changed(&mut self) {
        self.revision += 1;
        if self.available {
            self.due.get_or_insert_with(|| Instant::now() + SAVE_DELAY);
        }
    }

    pub fn finish(&mut self) {
        if let Some(wake) = self.wake.take()
            && self.available
            && (self.saved < self.revision || self.failed)
        {
            let _ = wake.send((self.revision, self.book.clone()));
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(scope: &str, conversation: &str) -> Location {
        Location {
            scope: scope.into(),
            project: String::new(),
            conversation: conversation.into(),
        }
    }

    #[test]
    fn edits_keep_conversations_and_profiles_separate() {
        let a = place("one", "");
        let b = place("one", "existing");
        let other = place("two", "");
        let mut book = Book::default();
        assert!(book.edit(a.clone(), "一"));
        assert!(book.edit(b.clone(), "二"));
        assert!(book.edit(other.clone(), "另一个中心"));
        assert!(book.edit(b.clone(), ""));
        assert_eq!(book.entry(&a).unwrap().text, "一");
        assert!(book.entry(&b).is_none());
        assert_eq!(book.entry(&other).unwrap().text, "另一个中心");
    }

    #[test]
    fn switched_composers_keep_same_named_files_and_choices_separate() {
        let platform = Arc::new(MemoryPlatform::default());
        let mut drafts = Drafts::start(platform.clone(), || {}).unwrap();
        let first = place("one", "original-chat");
        let blank = Location {
            project: "another-project".into(),
            ..place("one", "")
        };
        let other = place("two", "original-chat");
        let prepare = |content: &'static [u8]| {
            let file = crate::api::PreparedFile::new(
                platform.as_ref(),
                crate::InputFile {
                    name: "notes.txt".into(),
                    read: Box::new(content),
                },
            )
            .unwrap_or_else(|error| panic!("draft original: {}", error.message));
            DraftAttachment::new(file, None)
        };
        let original = prepare(b"original project notes");
        let later = prepare(b"another project notes");
        assert!(original != later);
        drafts.edit(first.clone(), "Summarize this.");
        let choices = ChatChoices {
            target: Some("device-id".into()),
            provider: "codex".into(),
            model: "specific-model".into(),
            effort: "high".into(),
            ..ChatChoices::default()
        };
        drafts.set_chat_choices(first.clone(), choices.clone());
        drafts.stash_composer(
            first.clone(),
            ComposerDraft {
                attachments: vec![original.clone()],
                references: vec![DraftReference {
                    input: ReferenceInput {
                        kind: "material".into(),
                        id: "versioned-source".into(),
                        revision: Some(2),
                        excerpt: "Original project".into(),
                    },
                    title: "Project brief".into(),
                }],
                ..ComposerDraft::default()
            },
        );
        drafts.stash_composer(
            blank.clone(),
            ComposerDraft {
                attachments: vec![later.clone()],
                ..ComposerDraft::default()
            },
        );

        assert!(drafts.most_recent("one", |_| true).unwrap() == blank);
        assert_eq!(drafts.text(&blank), "");
        let later_text = Location {
            project: blank.project.clone(),
            ..place("one", "text-only")
        };
        drafts.edit(later_text.clone(), "A newer draft with no attachment.");
        drafts.stash_composer(later_text.clone(), ComposerDraft::default());
        assert!(drafts.most_recent("one", |_| true).unwrap() == later_text);
        assert!(drafts.take_composer(&other).is_none());
        assert!(drafts.take_composer(&place("one", "")).is_none());
        let moved = Location {
            project: "moved-project".into(),
            ..first
        };
        assert_eq!(drafts.text(&moved), "Summarize this.");
        let restored = drafts.take_composer(&moved).unwrap();
        assert!(restored.attachments == [original]);
        assert_eq!(restored.references[0].input.revision, Some(2));
        assert!(drafts.chat_choices(&moved) == choices);
        assert!(drafts.chat_choices(&other) == ChatChoices::default());
        assert!(drafts.take_composer(&moved).is_none());
        let restored_blank = drafts.take_composer(&blank).unwrap();
        assert!(restored_blank.attachments == [later]);
        drafts.finish();
    }

    #[test]
    fn only_a_delivered_attempt_for_the_same_profile_removes_a_draft() {
        let first = place("one", "");
        let second = place("two", "");
        let mut book = Book::default();
        for location in [first.clone(), second.clone()] {
            book.edit(location, "待确认");
            book.drafts.last_mut().unwrap().attempt = Some(Attempt {
                id: "job".into(),
                retry_key: None,
            });
        }
        assert!(!book.acknowledge("one", |_| false));
        assert!(book.acknowledge("one", |id| id == "job"));
        assert!(book.entry(&first).is_none());
        assert_eq!(book.entry(&second).unwrap().text, "待确认");
    }

    #[test]
    fn settings_survive_send_and_restart_with_a_legacy_draft() {
        let blank = place("one", "");
        let old_book = serde_json::to_vec(&[Entry {
            location: blank.clone(),
            text: "第一条消息".into(),
            attempt: Some(Attempt {
                id: "delivered".into(),
                retry_key: None,
            }),
        }])
        .unwrap();
        let platform = Arc::new(MemoryPlatform(std::sync::Mutex::new(old_book)));
        let reopen = || {
            let (signal, ready) = mpsc::channel();
            let mut drafts = Drafts::start(platform.clone(), move || {
                let _ = signal.send(());
            })
            .unwrap();
            ready.recv_timeout(Duration::from_secs(3)).unwrap();
            assert!(drafts.receive());
            drafts
        };
        let mut drafts = reopen();
        assert_eq!(drafts.text(&blank), "第一条消息");
        let choices = ChatChoices {
            provider: "deepseek".into(),
            model: "deepseek-flash".into(),
            effort: "high".into(),
            target: Some("worker".into()),
            ..ChatChoices::default()
        };
        drafts.set_chat_choices(blank.clone(), choices.clone());
        drafts.set_preferred_device("one", Some("center"));
        drafts.acknowledge("one", |id| (id == "delivered").then_some("chat"));
        drafts.finish();

        let mut drafts = reopen();
        assert!(drafts.chat_choices(&blank) == ChatChoices::default());
        assert_eq!(drafts.text(&blank), "");
        assert!(drafts.chat_choices(&place("one", "chat")) == choices);
        assert!(drafts.chat_choices(&place("another", "chat")) == ChatChoices::default());
        assert_eq!(drafts.preferred_device("one"), Some("center"));
        assert_eq!(drafts.preferred_device("another"), None);
        drafts.finish();
    }
    #[derive(Default)]
    struct MemoryPlatform(std::sync::Mutex<Vec<u8>>);

    impl Platform for MemoryPlatform {
        fn load_local(&self, _: LocalRecord) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
            let data = self.0.lock().unwrap();
            Ok((!data.is_empty()).then(|| Zeroizing::new(data.clone())))
        }

        fn store_local(&self, _: LocalRecord, data: &[u8]) -> Result<(), String> {
            *self.0.lock().unwrap() = data.to_vec();
            Ok(())
        }

        fn pick_inputs(&self, _multiple: bool) -> Result<Vec<crate::InputFile>, String> {
            unreachable!()
        }

        fn pick_output(&self, _: &str) -> Result<Option<Box<dyn std::io::Write + Send>>, String> {
            unreachable!()
        }
    }

    #[test]
    fn submission_id_is_persisted_before_the_send_is_released() {
        let platform = Arc::new(MemoryPlatform::default());
        let (signal, ready) = mpsc::channel();
        let mut drafts = Drafts::start(platform.clone(), move || {
            signal.send(()).unwrap();
        })
        .unwrap();
        ready.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(drafts.receive());
        let key = place("one", "");
        drafts.edit(key.clone(), "未发送");
        let revision = drafts
            .mark_attempt(
                &key,
                Attempt {
                    id: "stable-request".into(),
                    retry_key: Some("same-payload".into()),
                },
            )
            .unwrap();
        assert!(drafts.awaiting(revision));
        ready.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(!drafts.receive());
        assert!(!drafts.awaiting(revision));

        let bytes = platform.load_local(LocalRecord::Drafts).unwrap().unwrap();
        let book = serde_json::from_slice::<StoredBook>(&bytes)
            .unwrap()
            .into_book();
        assert_eq!(
            book.entry(&key).unwrap().attempt.as_ref().unwrap().id,
            "stable-request"
        );

        // An edit followed immediately by closing the window bypasses the debounce.
        drafts.edit(key.clone(), "最后编辑");
        drafts.finish();
        let bytes = platform.load_local(LocalRecord::Drafts).unwrap().unwrap();
        let book = serde_json::from_slice::<StoredBook>(&bytes)
            .unwrap()
            .into_book();
        assert_eq!(book.entry(&key).unwrap().text, "最后编辑");
        assert!(book.entry(&key).unwrap().attempt.is_none());
    }
}
