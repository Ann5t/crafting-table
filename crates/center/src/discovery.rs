use crate::{
    dot,
    error::{Problem, Result},
    library,
    storage::{Store, now, select, write_transaction},
    validate::{bounded, identifier, uuid},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    env,
    io::{self, Read},
    net::{IpAddr, SocketAddr, ToSocketAddrs},
    time::Duration,
};
use url::Url;
use uuid::Uuid;

pub(crate) fn public_https_url(raw: &str) -> Result<Url> {
    let rejected = || Problem::bad("请输入无凭据的公网 HTTPS 订阅地址。");
    let url = Url::parse(raw).map_err(|_| rejected())?;
    let domain = url
        .domain()
        .filter(|h| {
            h.contains('.')
                && !h.ends_with(".")
                && !h.ends_with(".local")
                && !h.ends_with(".localhost")
                && !h.ends_with(".internal")
        })
        .ok_or_else(rejected)?;
    if url.scheme() != "https"
        || domain.len() > 253
        || url.port_or_known_default() != Some(443)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(rejected());
    }
    Ok(url)
}

fn public_addr(addr: IpAddr) -> bool {
    match addr {
        IpAddr::V4(v) => {
            let [a, b, _, _] = v.octets();
            !v.is_private()
                && !v.is_loopback()
                && !v.is_link_local()
                && !v.is_broadcast()
                && !v.is_documentation()
                && a != 0
                && a < 224
                && !(a == 100 && (64..128).contains(&b))
                && !(a == 198 && (18..=19).contains(&b))
                && !(a == 192 && b == 0)
        }
        IpAddr::V6(v) => {
            let seg = v.segments();
            (seg[0] & 0xe000) == 0x2000
                && seg[0] != 0x2002
                && !(seg[0] == 0x2001 && (seg[1] == 0xdb8 || seg[1] < 0x200))
        }
    }
}

pub(crate) fn sources(db: &Connection, project: &str) -> Result<Value> {
    let project = identifier(project)?;
    library::project_info(db, &project)?;
    let sources = select(
        db,
        "SELECT id,url,last_checked,last_error FROM project_sources WHERE project=?1 ORDER BY url",
        &[&project],
        |r| {
            Ok(json!({
        "id":r.get::<_,String>(0)?,"url":r.get::<_,String>(1)?,"last_checked":r.get::<_,f64>(2)?,"last_error":r.get::<_,String>(3)?}))
        },
    )?;
    Ok(json!({"sources":sources}))
}
pub(crate) fn edit_source(db: &mut Connection, project: &str, body: &Value) -> Result<Value> {
    let project = identifier(project)?;
    let tx = write_transaction(db)?;
    library::project_info(&tx, &project)?;
    if body["remove"] == true {
        let id = uuid(&body["id"])?;
        tx.execute(
            "DELETE FROM project_sources WHERE project=?1 AND id=?2",
            params![project, id],
        )?;
        tx.commit()?;
        return Ok(json!({"id":id}));
    }
    let url = public_https_url(bounded(&body["url"], 2048, false)?)?;
    let candidate = Uuid::new_v4().to_string();
    tx.execute(
        "INSERT OR IGNORE INTO project_sources(id,project,url) VALUES(?1,?2,?3)",
        params![candidate, project, url.as_str()],
    )?;
    let id: String = tx.query_row(
        "SELECT id FROM project_sources WHERE project=?1 AND url=?2",
        params![project, url.as_str()],
        |r| r.get(0),
    )?;
    tx.commit()?;
    Ok(json!({"id":id,"url":url.as_str()}))
}

fn resolve_public(host: &str) -> io::Result<Vec<SocketAddr>> {
    let addresses: Vec<_> = host.to_socket_addrs()?.collect();
    if addresses.is_empty() || addresses.iter().any(|a| !public_addr(a.ip())) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "public feed required",
        ));
    }
    Ok(addresses)
}

fn fetch(url: &str) -> std::result::Result<String, &'static str> {
    let url = public_https_url(url).map_err(|_| "来源地址不符合要求。")?;
    let host = url.domain().ok_or("来源缺少域名。")?;
    let mut builder = ureq::AgentBuilder::new()
        .redirects(0)
        .try_proxy_from_env(false)
        .timeout(Duration::from_secs(12));
    if let Some(proxy) = env::var_os("CRAFTING_TABLE_OUTBOUND_PROXY")
        .or_else(|| env::var_os("ANTOU_OUTBOUND_PROXY"))
        .and_then(|value| value.into_string().ok())
        .filter(|s| !s.is_empty())
    {
        resolve_public(&format!("{host}:443")).map_err(|_| "来源未解析到公网。")?;
        // The configured outbound proxy resolves the public URL on its own network.
        builder = builder.proxy(ureq::Proxy::new(proxy).map_err(|_| "中心代理配置无效。")?);
    } else {
        builder = builder.resolver(resolve_public);
    }
    let reply = builder
        .build()
        .get(url.as_str())
        .set(
            "Accept",
            "application/atom+xml, application/rss+xml, application/xml, text/xml",
        )
        .call()
        .map_err(|_| "无法通过中心出口读取订阅。")?;
    if reply.status() != 200 {
        return Err("订阅没有返回正文。");
    }
    let mut data = Vec::new();
    reply
        .into_reader()
        .take(2_000_001)
        .read_to_end(&mut data)
        .map_err(|_| "订阅读取中断。")?;
    if data.len() > 2_000_000 {
        return Err("订阅文件太大。");
    }
    String::from_utf8(data).map_err(|_| "订阅正文需使用 UTF-8。")
}

fn plain(text: &str) -> String {
    let mut tag = false;
    let raw: String = text
        .chars()
        .filter(|c| match c {
            '<' => {
                tag = true;
                false
            }
            '>' => {
                tag = false;
                false
            }
            _ => !tag,
        })
        .take(2600)
        .collect();
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}
pub(crate) fn index_feed(db: &Connection, project: &str, source: &str, xml: &str) -> Result<()> {
    let source = public_https_url(source)?;
    let doc = roxmltree::Document::parse(xml)
        .map_err(|_| Problem::bad("此来源未返回有效 RSS 或 Atom。"))?;
    if !matches!(doc.root_element().tag_name().name(), "rss" | "feed" | "RDF") {
        return Err(Problem::bad("此来源未返回 RSS 或 Atom。"));
    }
    for entry in doc
        .descendants()
        .filter(|n| n.is_element() && matches!(n.tag_name().name(), "item" | "entry"))
        .take(80)
    {
        let find = |names: &[&str]| {
            entry
                .children()
                .find(|n| n.is_element() && names.contains(&n.tag_name().name()))
        };
        let title = plain(find(&["title"]).and_then(|n| n.text()).unwrap_or(""));
        if title.is_empty() {
            continue;
        }
        let summary = plain(
            find(&["summary", "description", "content", "encoded"])
                .and_then(|n| n.text())
                .unwrap_or(""),
        );
        let link = entry.children().find(|n| {
            n.is_element()
                && n.tag_name().name() == "link"
                && n.attribute("rel").is_none_or(|r| r == "alternate")
        });
        let href = link
            .and_then(|n| n.attribute("href").or(n.text()))
            .and_then(|href| source.join(href.trim()).ok())
            .and_then(|link| public_https_url(link.as_str()).ok());
        let link = href.as_ref().unwrap_or(&source);
        let evidence = format!("{title} {summary}");
        dot::evidence(
            db,
            project,
            dot::Evidence {
                kind: "feed",
                material: "",
                name: &title,
                sha: &crate::auth::digest(evidence.as_bytes()),
                text: &evidence,
                url: link.as_str(),
                revision: None,
            },
        )?;
    }
    Ok(())
}

pub(crate) fn start(store: Store) {
    tokio::spawn(async move {
        loop {
            let due=store.run(|_,db|{
                dot::review_project(db)?;
                let tx=write_transaction(db)?;
                let item:Option<(String,String,String)>=tx.query_row("SELECT id,project,url FROM project_sources s
                    WHERE last_checked<?1 AND EXISTS(SELECT 1 FROM project_watches w WHERE w.project=s.project)
                    ORDER BY last_checked,id LIMIT 1",[now()-3600.0],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
                if let Some((id,_,_))=&item{tx.execute("UPDATE project_sources SET last_checked=?1 WHERE id=?2",params![now(),id])?;}
                tx.commit()?;
                Ok(item)
            }).await;
            if let Ok(Some((id, project, url))) = due {
                let source = url.clone();
                let response = tokio::task::spawn_blocking(move || fetch(&source)).await;
                let _ = store
                    .run(move |_, db| {
                        let tx = write_transaction(db)?;
                        let active: bool = tx.query_row(
                            "SELECT EXISTS(SELECT 1 FROM project_sources WHERE id=?1)",
                            [&id],
                            |r| r.get(0),
                        )?;
                        if !active {
                            return Ok(());
                        }
                        let error = match response {
                            Ok(Ok(xml)) => index_feed(&tx, &project, &url, &xml)
                                .err()
                                .map(|e| e.to_string())
                                .unwrap_or_default(),
                            Ok(Err(e)) => e.to_owned(),
                            Err(_) => "检索中断。".into(),
                        };
                        tx.execute(
                            "UPDATE project_sources SET last_error=?1 WHERE id=?2",
                            params![error, id],
                        )?;
                        tx.commit()?;
                        Ok(())
                    })
                    .await;
            } else {
                tokio::time::sleep(Duration::from_secs(15)).await;
            }
        }
    });
}
