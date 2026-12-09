use std::{
    collections::{HashMap, VecDeque},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tokio::{sync::watch, time};
use uuid::Uuid;

use crate::error::{Problem, Result};

pub(crate) const MAX_TEXT: usize = 256 * 1024;
const MAX_REASONING: usize = 8 * 1024;
const LIVE_FOR: Duration = Duration::from_secs(360);
const PRUNE_INTERVAL: Duration = Duration::from_secs(30);
const MAX_EVENTS: usize = 256;
const MAX_EVENT_BYTES: usize = 512 * 1024;

#[derive(Clone)]
pub(crate) struct Replies(watch::Sender<Feed>);

struct Feed {
    epoch: Uuid,
    sequence: u64,
    oldest: u64,
    refresh: u64,
    active: HashMap<String, ActiveReply>,
    prune_at: time::Instant,
    events: VecDeque<(u64, Change)>,
    event_bytes: usize,
}

struct ActiveReply {
    sequence: u64,
    text: String,
    thinking: bool,
    touched: time::Instant,
}

#[derive(Deserialize)]
pub(crate) struct Write {
    pub(crate) sequence: u64,
    pub(crate) offset: Option<usize>,
    pub(crate) text: String,
    reasoning: Option<String>,
}

#[derive(Clone, Serialize)]
struct Change {
    id: String,
    offset: Option<usize>,
    text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct Updates {
    cursor: String,
    reset: bool,
    refresh: bool,
    changes: Vec<Change>,
}

impl Replies {
    pub(crate) fn new() -> Self {
        Self(watch::Sender::new(Feed {
            epoch: Uuid::new_v4(),
            sequence: 0,
            oldest: 0,
            refresh: 0,
            active: HashMap::new(),
            prune_at: time::Instant::now() + PRUNE_INTERVAL,
            events: VecDeque::new(),
            event_bytes: 0,
        }))
    }

    pub(crate) fn publish(&self, id: String, write: Write) -> Result<()> {
        if write.sequence == 0
            || write.text.len() > MAX_TEXT
            || write.text.contains('\0')
            || write.reasoning.as_ref().is_some_and(|content| {
                !write.text.is_empty() || content.len() > MAX_REASONING || content.contains('\0')
            })
        {
            return Err(Problem::bad("回复片段格式无效或过长。"));
        }
        let mut result = Ok(());
        self.0.send_if_modified(|feed| {
            result = feed.publish(id, write);
            result.is_ok()
        });
        result
    }

    pub(crate) fn refresh(&self, finished: Option<&str>) {
        self.0.send_modify(|feed| {
            if let Some(id) = finished {
                feed.active.remove(id);
            }
            feed.sequence += 1;
            feed.refresh = feed.sequence;
        });
    }

    pub(crate) fn partial_text(&self, id: &str) -> String {
        self.0
            .borrow()
            .active
            .get(id)
            .filter(|reply| !reply.thinking)
            .map_or_else(String::new, |reply| reply.text.clone())
    }

    pub(crate) async fn wait(&self, cursor: Option<&str>) -> Updates {
        let mut receiver = self.0.subscribe();
        let after = {
            let feed = receiver.borrow_and_update();
            let after = feed.cursor(cursor);
            if after != Some(feed.sequence) {
                return feed.updates(after);
            }
            after
        };
        let _ = time::timeout(Duration::from_secs(15), receiver.changed()).await;
        receiver.borrow().updates(after)
    }
}

impl Feed {
    fn publish(&mut self, id: String, write: Write) -> Result<()> {
        let now = time::Instant::now();
        if now >= self.prune_at {
            self.active
                .retain(|_, reply| now.duration_since(reply.touched) < LIVE_FOR);
            self.prune_at = now + PRUNE_INTERVAL;
        }
        if write.offset.is_some() && !self.active.contains_key(&id) {
            return Err(Problem::conflict("请从头同步当前回复。"));
        }
        let reply = self
            .active
            .entry(id.clone())
            .or_insert_with(|| ActiveReply {
                sequence: 0,
                text: String::new(),
                thinking: false,
                touched: now,
            });
        if write.sequence <= reply.sequence {
            return Ok(());
        }
        let thinking = write.reasoning.is_some();
        let piece = write.reasoning.as_ref().unwrap_or(&write.text);
        let limit = if thinking { MAX_REASONING } else { MAX_TEXT };
        match write.offset {
            Some(offset)
                if thinking == reply.thinking
                    && offset == reply.text.len()
                    && offset + piece.len() <= limit =>
            {
                reply.text.push_str(piece);
            }
            Some(_) => return Err(Problem::conflict("请从头同步当前回复。")),
            None => reply.text.clone_from(piece),
        }
        reply.sequence = write.sequence;
        reply.touched = now;
        reply.thinking = thinking;
        self.sequence += 1;
        self.event_bytes += piece.len();
        self.events.push_back((
            self.sequence,
            Change {
                id,
                offset: write.offset,
                text: write.text,
                reasoning: write.reasoning,
            },
        ));
        while self.events.len() > MAX_EVENTS || self.event_bytes > MAX_EVENT_BYTES {
            if let Some((sequence, change)) = self.events.pop_front() {
                self.oldest = sequence;
                self.event_bytes -= change.reasoning.as_ref().unwrap_or(&change.text).len();
            }
        }
        Ok(())
    }

    fn cursor(&self, cursor: Option<&str>) -> Option<u64> {
        let (epoch, sequence) = cursor?.split_once(':')?;
        let sequence = sequence.parse().ok()?;
        (Uuid::parse_str(epoch).ok() == Some(self.epoch)
            && (self.oldest..=self.sequence).contains(&sequence))
        .then_some(sequence)
    }

    fn updates(&self, after: Option<u64>) -> Updates {
        let after = after.filter(|after| *after >= self.oldest);
        let changes = if let Some(after) = after {
            self.events
                .iter()
                .filter(|(sequence, change)| {
                    *sequence > after && self.active.contains_key(&change.id)
                })
                .map(|(_, change)| change.clone())
                .collect()
        } else {
            self.active
                .iter()
                .filter(|(_, reply)| reply.touched.elapsed() < LIVE_FOR)
                .map(|(id, reply)| Change {
                    id: id.clone(),
                    offset: None,
                    text: if reply.thinking {
                        String::new()
                    } else {
                        reply.text.clone()
                    },
                    reasoning: reply.thinking.then(|| reply.text.clone()),
                })
                .collect()
        };
        Updates {
            cursor: format!("{}:{}", self.epoch, self.sequence),
            reset: after.is_none(),
            refresh: after.is_none_or(|after| after < self.refresh),
            changes,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_feed_keeps_the_first_fragment_for_every_running_reply() {
        let replies = Replies::new();
        let ids: Vec<_> = (0..40).map(|i| format!("conversation-{i}")).collect();
        for id in &ids {
            replies
                .publish(
                    id.clone(),
                    Write {
                        sequence: 1,
                        offset: None,
                        text: id.clone(),
                        reasoning: None,
                    },
                )
                .unwrap();
        }
        let feed = replies.0.borrow();
        let snapshot = feed.updates(None);
        assert_eq!(snapshot.changes.len(), ids.len());
        for id in &ids {
            assert!(
                snapshot
                    .changes
                    .iter()
                    .any(|item| item.id == *id && item.text == *id)
            );
        }
    }
}
