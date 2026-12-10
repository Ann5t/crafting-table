use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use reqwest::Url;
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::{
    Platform,
    api::{CloudCodex, Connection, Error},
};

pub(crate) struct Listener(Arc<AtomicBool>);

impl Listener {
    pub(crate) fn start(
        connection: Arc<Connection>,
        platform: &dyn Platform,
    ) -> Result<(CloudCodex, Self), Error> {
        let callback_error = "无法在本机启动 ChatGPT 授权。";
        let server = TcpListener::bind(("127.0.0.1", 0)).map_err(|_| callback_error)?;
        server.set_nonblocking(true).map_err(|_| callback_error)?;
        let port = server.local_addr().map_err(|_| callback_error)?.port();
        let mut status = connection.start_chatgpt_login(port)?;
        let attempt = status.attempt.clone().ok_or(callback_error)?;
        let result = (|| {
            let authorization = status
                .authorization_url
                .take()
                .and_then(|url| Url::parse(&url).ok())
                .ok_or(callback_error)?;
            let state = authorization_state(&authorization, platform.is_qa())
                .ok_or("中枢提供的 ChatGPT 授权地址无效。")?;
            let listener = Self(Arc::new(AtomicBool::new(false)));
            let owner = connection.clone();
            let pending = attempt.clone();
            let cancelled = listener.0.clone();
            thread::Builder::new()
                .name("chatgpt-login".into())
                .spawn(move || wait(server, owner, &pending, &state, &cancelled))
                .map_err(|_| callback_error)?;
            platform.open_browser(authorization.as_str(), false)?;
            Ok((status, listener))
        })();
        if result.is_err() {
            let _ = connection.cancel_chatgpt_login(&attempt);
        }
        result
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

fn authorization_state(url: &Url, qa: bool) -> Option<String> {
    let official = url.scheme() == "https"
        && url.host_str() == Some("auth.openai.com")
        && url.port().is_none();
    let fixture = qa && url.scheme() == "http" && url.host_str() == Some("127.0.0.1");
    if !(official || fixture)
        || url.path() != "/api/accounts/authorize"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    url.query_pairs()
        .find(|(key, _)| key == "state")
        .map(|(_, state)| state.into_owned())
        .filter(|state| !state.is_empty())
}

fn wait(
    server: TcpListener,
    owner: Arc<Connection>,
    attempt: &str,
    state: &str,
    cancelled: &AtomicBool,
) {
    let deadline = Instant::now() + Duration::from_secs(600);
    while !cancelled.load(Ordering::Relaxed) && Instant::now() < deadline {
        let mut stream = match server.accept() {
            Ok((stream, _)) => stream,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(100));
                continue;
            }
            Err(_) => break,
        };
        if stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .is_err()
            || stream
                .set_write_timeout(Some(Duration::from_secs(2)))
                .is_err()
        {
            continue;
        }
        let Some(payload) = callback(&stream, state) else {
            reply(
                &mut stream,
                "400 Bad Request",
                "这不是工作台当前的授权回执。",
            );
            continue;
        };
        if cancelled.load(Ordering::Relaxed) {
            return;
        }
        let authorized = owner.finish_chatgpt_login(attempt, &payload).is_ok();
        let message = if authorized {
            "ChatGPT 套餐已授权，可以关闭此页，返回工作台。"
        } else {
            "ChatGPT 授权未完成，请返回工作台查看连接状态。"
        };
        reply(&mut stream, "200 OK", message);
        return;
    }
    let _ = owner.cancel_chatgpt_login(attempt);
}

fn callback(stream: &TcpStream, state: &str) -> Option<Value> {
    let mut reader = BufReader::new(stream.take(16 * 1024));
    let mut line = Zeroizing::new(String::new());
    reader.read_line(&mut line).ok()?;
    let mut request = line.split_ascii_whitespace();
    if request.next()? != "GET" {
        return None;
    }
    let path = request.next()?;
    if !path.starts_with("/auth/callback?") {
        return None;
    }
    let url = Url::parse(&format!("http://127.0.0.1{path}")).ok()?;
    let mut headers = String::new();
    loop {
        headers.clear();
        match reader.read_line(&mut headers).ok()? {
            0 => return None,
            _ if headers == "\r\n" || headers == "\n" => break,
            _ => (),
        }
    }
    let mut values = serde_json::Map::new();
    for (key, value) in url.query_pairs() {
        if matches!(key.as_ref(), "state" | "code" | "client_id" | "error")
            && values.insert(key.into_owned(), json!(value)).is_some()
        {
            return None;
        }
    }
    (values.get("state").and_then(Value::as_str) == Some(state)).then_some(Value::Object(values))
}

fn reply(stream: &mut TcpStream, status: &str, message: &str) {
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\n\
         X-Content-Type-Options: nosniff\r\nConnection: close\r\n\
         Content-Length: {}\r\n\r\n{message}",
        message.len(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_accepts_only_the_pending_openai_callback() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let send = |path| {
            let mut browser = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            write!(browser, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
            callback(&listener.accept().unwrap().0, "expected")
        };
        assert!(send("/auth/callback?state=wrong&code=fixture").is_none());
        assert!(send("/favicon.ico?state=expected&code=fixture").is_none());
        assert!(send("/auth/callback?state=expected&state=wrong").is_none());
        assert_eq!(
            send("/auth/callback?state=expected&code=fixture%2Dcode&client_id=fixture").unwrap(),
            json!({"state":"expected","code":"fixture-code","client_id":"fixture"})
        );
        let fixture =
            Url::parse("http://127.0.0.1:8080/api/accounts/authorize?state=value").unwrap();
        assert!(authorization_state(&fixture, false).is_none());
        assert_eq!(
            authorization_state(&fixture, true).as_deref(),
            Some("value")
        );
    }
}
