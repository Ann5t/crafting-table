use crate::error::{Problem, Result};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use uuid::Uuid;

const ONLINE_FOR: Duration = Duration::from_secs(40);
const LOGIN_FOR: Duration = Duration::from_secs(600);

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Worker {
    Offline,
    MissingCli,
    MissingWorkspace,
    SignedOut,
    OtherAuth,
    Unavailable,
    Ready,
}

#[derive(Deserialize, Serialize)]
struct Model {
    id: String,
    name: String,
    #[serde(default)]
    efforts: Vec<String>,
    #[serde(default)]
    default: bool,
}

#[derive(Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
enum LoginUpdate {
    Verify { code: String },
    Done,
    Failed,
}

#[derive(Deserialize)]
struct LoginReport {
    id: String,
    #[serde(flatten)]
    update: LoginUpdate,
}

#[derive(Deserialize)]
pub(crate) struct Report {
    worker: Worker,
    #[serde(default)]
    models: Vec<Model>,
    login: Option<LoginReport>,
}

enum Phase {
    Waiting,
    Verify(String),
    Failed,
    Expired,
}

struct Attempt {
    id: Uuid,
    deadline: Instant,
    phase: Phase,
}

impl Attempt {
    fn active(&self) -> bool {
        matches!(self.phase, Phase::Waiting | Phase::Verify(_))
    }
}

#[derive(Default)]
struct State {
    worker: Option<(Worker, Instant)>,
    models: Vec<Model>,
    attempt: Option<Attempt>,
}

impl State {
    fn worker(&self) -> Worker {
        match self.worker {
            Some((worker, seen)) if seen.elapsed() < ONLINE_FOR => worker,
            _ => Worker::Offline,
        }
    }

    fn expire(&mut self) {
        if let Some(attempt) = &mut self.attempt
            && attempt.active()
            && Instant::now() >= attempt.deadline
        {
            attempt.phase = Phase::Expired;
        }
    }

    fn snapshot(&self) -> Value {
        let (phase, code) = match self.attempt.as_ref().map(|attempt| &attempt.phase) {
            None => ("idle", ""),
            Some(Phase::Waiting) => ("waiting", ""),
            Some(Phase::Verify(code)) => ("verify", code.as_str()),
            Some(Phase::Failed) => ("failed", ""),
            Some(Phase::Expired) => ("expired", ""),
        };
        let worker = self.worker();
        let models = if matches!(worker, Worker::Ready) {
            self.models.as_slice()
        } else {
            &[]
        };
        json!({"worker":worker,"models":models,"phase":phase,"code":code,
            "attempt":self.attempt.as_ref().map(|attempt| attempt.id.to_string())})
    }
}

#[derive(Clone, Default)]
pub(crate) struct CloudCodex(Arc<Mutex<State>>);

impl CloudCodex {
    fn state(&self) -> Result<MutexGuard<'_, State>> {
        let mut state = self.0.lock().map_err(|_| {
            Problem::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "暂时无法读取云端 Codex 状态。",
            )
        })?;
        state.expire();
        Ok(state)
    }

    pub(crate) fn status(&self) -> Result<Value> {
        Ok(self.state()?.snapshot())
    }

    pub(crate) fn start(&self) -> Result<Value> {
        let mut state = self.state()?;
        if state.attempt.as_ref().is_some_and(Attempt::active) {
            return Ok(state.snapshot());
        }
        if !matches!(state.worker(), Worker::SignedOut | Worker::Ready) {
            return Err(Problem::new(
                StatusCode::CONFLICT,
                "云端执行端还不能发起 ChatGPT 登录。请检查云端连接状态。",
            ));
        }
        state.attempt = Some(Attempt {
            id: Uuid::new_v4(),
            deadline: Instant::now() + LOGIN_FOR,
            phase: Phase::Waiting,
        });
        Ok(state.snapshot())
    }

    pub(crate) fn cancel(&self, id: Uuid) -> Result<Value> {
        let mut state = self.state()?;
        if state
            .attempt
            .as_ref()
            .is_some_and(|attempt| attempt.id == id)
        {
            state.attempt = None;
        }
        Ok(state.snapshot())
    }

    pub(crate) fn exchange(&self, report: Report) -> Result<Value> {
        let mut state = self.state()?;
        state.worker = Some((report.worker, Instant::now()));
        state.models = report
            .models
            .into_iter()
            .filter(|model| {
                !model.id.is_empty()
                    && model.id.len() <= 128
                    && model.id.bytes().all(|byte| byte.is_ascii_graphic())
                    && !model.name.trim().is_empty()
                    && model.name.len() <= 160
                    && !model.name.chars().any(char::is_control)
            })
            .map(|mut model| {
                model.efforts.retain(|effort| {
                    crate::model_catalog::efforts("codex", &model.id).contains(&effort.as_str())
                });
                model.efforts.truncate(8);
                model
            })
            .take(64)
            .collect();
        if let Some(update) = report.login
            && let Some(attempt) = &mut state.attempt
            && Uuid::parse_str(&update.id).ok() == Some(attempt.id)
            && attempt.active()
        {
            match update.update {
                LoginUpdate::Verify { code } if valid_code(&code) => {
                    attempt.phase = Phase::Verify(code);
                }
                LoginUpdate::Done if matches!(report.worker, Worker::Ready) => {
                    state.attempt = None;
                }
                _ => attempt.phase = Phase::Failed,
            }
        }
        let requested = state
            .attempt
            .as_ref()
            .filter(|a| a.active())
            .map(|a| a.id.to_string());
        Ok(json!({"login":requested}))
    }
}

fn valid_code(code: &str) -> bool {
    (6..=20).contains(&code.len())
        && code
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'-')
        && code.bytes().any(|byte| byte.is_ascii_alphanumeric())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_device_codes_are_cleared_and_cannot_be_restored() -> Result<()> {
        let cloud = CloudCodex::default();
        cloud.exchange(Report {
            worker: Worker::SignedOut,
            models: vec![],
            login: None,
        })?;
        let requested = cloud.start()?;
        let id = requested["attempt"].as_str().unwrap().to_owned();
        let verify = || Report {
            worker: Worker::SignedOut,
            models: vec![],
            login: Some(LoginReport {
                id: id.clone(),
                update: LoginUpdate::Verify {
                    code: "ABCD-1234".to_owned(),
                },
            }),
        };
        assert_eq!(cloud.exchange(verify())?["login"], id.as_str());
        assert_eq!(cloud.status()?["code"], "ABCD-1234");
        cloud.state()?.attempt.as_mut().unwrap().deadline = Instant::now();
        assert!(cloud.exchange(verify())?["login"].is_null());
        let expired = cloud.status()?;
        assert_eq!(expired["phase"], "expired");
        assert_eq!(expired["code"], "");
        assert_ne!(cloud.start()?["attempt"], id.as_str());
        Ok(())
    }
}
