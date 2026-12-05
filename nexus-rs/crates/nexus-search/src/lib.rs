//! 统一检索：把记忆、任务、适配器摊成同一种 `Doc`，用同一套规则排序。
//!
//! 排序规则简单到能背下来：
//! - 标题命中 +10，正文每次命中 +1（最多 5 次）；
//! - 同分按时间新到旧。
//!
//! 不做模糊匹配、不做分词——中文分词是个无底洞，而这里要的是"我搜得到"，
//! 不是"搜索引擎级的相关性"。

#[derive(Debug, Clone, Default)]
pub struct Doc {
    pub kind: String,
    pub id: String,
    pub title: String,
    pub body: String,
    pub ts: f64,
}

#[derive(Debug, Clone)]
pub struct Hit {
    pub kind: String,
    pub id: String,
    pub title: String,
    pub snippet: String,
    pub score: i32,
    pub ts: f64,
}

const SNIPPET_MAX: usize = 120;

fn snippet_of(body: &str, ql: &str) -> String {
    for line in body.lines() {
        if line.to_lowercase().contains(ql) {
            let s = line.trim();
            if s.chars().count() <= SNIPPET_MAX {
                return s.to_string();
            }
            let cut: String = s.chars().take(SNIPPET_MAX).collect();
            return format!("{cut}…");
        }
    }
    let first = body.lines().next().unwrap_or("").trim();
    let cut: String = first.chars().take(SNIPPET_MAX).collect();
    cut
}

pub fn score_doc(d: &Doc, q: &str) -> Option<i32> {
    let ql = q.trim().to_lowercase();
    if ql.is_empty() {
        return None;
    }
    let title_hit = d.title.to_lowercase().contains(&ql);
    let body_hits = d.body.to_lowercase().matches(&ql).count();
    if !title_hit && body_hits == 0 {
        return None;
    }
    Some(if title_hit { 10 } else { 0 } + body_hits.min(5) as i32)
}

pub fn search(docs: &[Doc], q: &str, limit: usize) -> Vec<Hit> {
    let ql = q.trim().to_lowercase();
    let mut hits: Vec<Hit> = docs
        .iter()
        .filter_map(|d| {
            let score = score_doc(d, q)?;
            Some(Hit {
                kind: d.kind.clone(),
                id: d.id.clone(),
                title: d.title.clone(),
                snippet: snippet_of(&d.body, &ql),
                score,
                ts: d.ts,
            })
        })
        .collect();
    hits.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then(b.ts.partial_cmp(&a.ts).unwrap_or(std::cmp::Ordering::Equal))
    });
    hits.truncate(limit);
    hits
}

/// 给聊天回复用的一行摘要。
impl Hit {
    pub fn line(&self) -> String {
        format!("[{}] {} — {}", self.kind, self.title, self.snippet)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(kind: &str, id: &str, title: &str, body: &str, ts: f64) -> Doc {
        Doc {
            kind: kind.into(),
            id: id.into(),
            title: title.into(),
            body: body.into(),
            ts,
        }
    }

    #[test]
    fn title_beats_body() {
        let docs = vec![
            doc("job", "J-1", "普通任务", "结果里出现了 应力 两个字", 100.0),
            doc("memory", "m1", "应力 的记录", "其它内容", 50.0),
        ];
        let hits = search(&docs, "应力", 10);
        assert_eq!(hits[0].id, "m1", "标题命中应该排前面");
        assert_eq!(hits.len(), 2);
    }

    #[test]
    fn case_insensitive() {
        let docs = vec![doc("job", "J-1", "ANSYS Run", "MAXIMUM STRESS = 1", 1.0)];
        assert_eq!(search(&docs, "ansys", 10).len(), 1);
        assert_eq!(search(&docs, "maximum", 10).len(), 1);
        assert!(search(&docs, "nothing", 10).is_empty());
    }

    #[test]
    fn same_score_newer_first() {
        let docs = vec![
            doc("job", "old", "应力", "", 10.0),
            doc("job", "new", "应力", "", 20.0),
        ];
        let hits = search(&docs, "应力", 10);
        assert_eq!(hits[0].id, "new");
    }

    #[test]
    fn snippet_is_the_matching_line() {
        let docs = vec![doc(
            "job",
            "J-9",
            "x",
            "第一行\n第二行 MAXIMUM STRESS = 214.6 MPa\n第三行",
            1.0,
        )];
        let hits = search(&docs, "stress", 10);
        assert_eq!(hits[0].snippet, "第二行 MAXIMUM STRESS = 214.6 MPa");
    }

    #[test]
    fn limit_and_empty_query() {
        let docs: Vec<Doc> = (0..20).map(|i| doc("job", &format!("J-{i}"), "应力", "", i as f64)).collect();
        assert_eq!(search(&docs, "应力", 5).len(), 5);
        assert!(search(&docs, "   ", 5).is_empty());
    }

    #[test]
    fn empty_body_snippet_does_not_panic() {
        let docs = vec![doc("adapter", "a", "应力 适配器", "", 1.0)];
        let hits = search(&docs, "应力", 10);
        assert_eq!(hits[0].snippet, "");
    }
}
