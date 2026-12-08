use std::{
    future::{Future, pending},
    io::{self, Read},
    time::Duration,
};

use anyhow::{Result, ensure};
use bytes::Bytes;
use reqwest::{Client, RequestBuilder, Response, redirect::Policy};
use serde_json::Value;
use tokio::{runtime::Runtime, sync::watch};

pub(crate) fn client(timeout: Duration, proxy: Option<&str>) -> Result<Client> {
    let mut client = Client::builder()
        .redirect(Policy::none())
        .no_proxy()
        .connect_timeout(Duration::from_secs(10))
        .timeout(timeout);
    if let Some(address) = proxy {
        client = client.proxy(reqwest::Proxy::all(address)?);
    }
    Ok(client.build()?)
}

pub(crate) fn send(
    runtime: &Runtime,
    request: RequestBuilder,
    mut stop: Option<watch::Receiver<bool>>,
) -> io::Result<Body<'_>> {
    let response = while_active(runtime, &mut stop, async { request.send().await })?;
    Ok(Body {
        runtime,
        stop,
        response,
        chunk: Bytes::new(),
    })
}

pub(crate) struct Body<'a> {
    runtime: &'a Runtime,
    stop: Option<watch::Receiver<bool>>,
    pub(crate) response: Response,
    chunk: Bytes,
}

impl Body<'_> {
    pub(crate) fn json(self, limit: usize) -> Result<Value> {
        let mut data = Vec::new();
        self.take(limit as u64 + 1).read_to_end(&mut data)?;
        ensure!(data.len() <= limit, "模型服务响应超出大小限制");
        Ok(serde_json::from_slice(&data)?)
    }
}

impl Read for Body<'_> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if output.is_empty() {
            return Ok(0);
        }
        while self.chunk.is_empty() {
            let Some(chunk) = while_active(self.runtime, &mut self.stop, self.response.chunk())?
            else {
                return Ok(0);
            };
            self.chunk = chunk;
        }
        let size = output.len().min(self.chunk.len());
        output[..size].copy_from_slice(&self.chunk.split_to(size));
        Ok(size)
    }
}

fn while_active<T>(
    runtime: &Runtime,
    stop: &mut Option<watch::Receiver<bool>>,
    request: impl Future<Output = reqwest::Result<T>>,
) -> io::Result<T> {
    let stopped = async {
        if let Some(stop) = stop
            && stop.wait_for(|value| *value).await.is_ok()
        {
            return;
        }
        pending::<()>().await;
    };
    runtime.block_on(async {
        tokio::select! {
            biased;
            () = stopped => Err(io::Error::new(io::ErrorKind::ConnectionAborted, "已停止回复")),
            result = request => result.map_err(io::Error::other),
        }
    })
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        sync::mpsc,
        thread,
        time::Instant,
    };

    use super::*;

    #[test]
    fn stop_interrupts_a_provider_waiting_to_send_headers_or_body() -> Result<()> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        let http = client(Duration::from_secs(5), None)?;
        for headers in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0")?;
            listener.set_nonblocking(true)?;
            let url = format!("http://{}", listener.local_addr()?);
            let (arrived, pending) = mpsc::channel();
            let (stop, signal) = watch::channel(false);
            thread::scope(|scope| -> Result<()> {
                scope.spawn(move || {
                    let start = Instant::now();
                    let socket = loop {
                        match listener.accept() {
                            Ok((socket, _)) => break socket,
                            Err(error)
                                if error.kind() == io::ErrorKind::WouldBlock
                                    && start.elapsed() < Duration::from_secs(2) =>
                            {
                                thread::sleep(Duration::from_millis(10));
                            }
                            Err(error) => panic!("fixture did not see a connection: {error}"),
                        }
                    };
                    socket.set_nonblocking(false).unwrap();
                    socket
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .unwrap();
                    let mut request = BufReader::new(socket);
                    for line in request.by_ref().lines() {
                        if line.unwrap().is_empty() {
                            break;
                        }
                    }
                    if headers {
                        request
                            .get_mut()
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n")
                            .unwrap();
                    }
                    arrived.send(()).unwrap();
                    let closed = request.read(&mut [0u8; 1]);
                    assert!(
                        matches!(closed, Ok(0))
                            || closed
                                .is_err_and(|error| error.kind() == io::ErrorKind::ConnectionReset)
                    );
                });
                scope.spawn(move || {
                    pending.recv_timeout(Duration::from_secs(2)).unwrap();
                    thread::sleep(Duration::from_millis(80));
                    stop.send(true).unwrap();
                });
                let start = Instant::now();
                let request = send(&runtime, http.get(url), Some(signal));
                let error = match request {
                    Ok(mut body) => {
                        assert!(headers);
                        body.read(&mut [0u8; 1]).unwrap_err()
                    }
                    Err(error) => {
                        assert!(!headers);
                        error
                    }
                };
                assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted, "{error:?}");
                assert!(start.elapsed() < Duration::from_secs(1));
                Ok(())
            })?;
        }
        Ok(())
    }
}
