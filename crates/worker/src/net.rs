use anyhow::{Context, Result, bail, ensure};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::{io::Read, time::Duration};
use ureq::{Agent, AgentBuilder, Error, Request};
use url::Url;

pub fn endpoint(raw: &str) -> Result<Url> {
    let url = Url::parse(raw).map_err(|_| anyhow::anyhow!("地址格式无效"))?;
    let local = match url.host() {
        Some(url::Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    ensure!(
        url.host().is_some() && (url.scheme() == "https" || (url.scheme() == "http" && local)),
        "远程连接需要 HTTPS，本机回环地址可使用 HTTP"
    );
    ensure!(
        url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "地址应只包含协议、主机、端口与路径"
    );
    Ok(url)
}

pub fn client(timeout: Duration, proxy: Option<&str>) -> Result<Agent> {
    let mut builder = AgentBuilder::new()
        .redirects(0)
        .try_proxy_from_env(false)
        .timeout_connect(Duration::from_secs(10))
        .timeout(timeout);
    if let Some(address) = proxy {
        let proxy =
            ureq::Proxy::new(address).map_err(|_| anyhow::anyhow!("执行节点的代理地址格式无效"))?;
        builder = builder.proxy(proxy);
    }
    Ok(builder.build())
}

pub fn response(result: std::result::Result<ureq::Response, Error>) -> Result<ureq::Response> {
    match result {
        Ok(resp) if (200..300).contains(&resp.status()) => Ok(resp),
        Ok(resp) | Err(Error::Status(_, resp)) => bail!("服务返回 HTTP {}", resp.status()),
        Err(Error::Transport(_)) => bail!("连接失败，请检查目标地址、代理和 TLS 证书"),
    }
}

pub fn read_json<T: DeserializeOwned>(response: ureq::Response, limit: usize) -> Result<T> {
    let mut buf = Vec::new();
    response
        .into_reader()
        .take(limit as u64 + 1)
        .read_to_end(&mut buf)?;
    ensure!(buf.len() <= limit, "服务响应超出大小限制");
    serde_json::from_slice(&buf).context("服务响应不是预期的 JSON")
}

pub fn post(req: Request, body: &Value) -> Result<ureq::Response> {
    response(req.send_json(body))
}
