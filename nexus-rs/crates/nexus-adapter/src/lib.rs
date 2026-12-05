//! 适配器：把"一款工程软件怎么跑"写成 YAML。
//!
//! 目标是让 ANSYS / EDA / CAD 这类只有图形界面的软件，变成可复用的任务类型：
//! 输入是什么、命令怎么拼、跑多久算超时、产物在哪、结果怎么解析。
//!
//! 这个 crate 只做**纯逻辑**：解析、校验、模板替换、正则提取。
//! 真正起进程的是 agent。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Adapter {
    pub id: String,
    #[serde(default)]
    pub display: String,
    #[serde(default)]
    pub os: Vec<String>,
    #[serde(default)]
    pub requires: Requires,
    #[serde(default)]
    pub inputs: BTreeMap<String, InputSpec>,
    pub run: RunSpec,
    #[serde(default)]
    pub artifacts: Vec<String>,
    #[serde(default)]
    pub parse: BTreeMap<String, String>,
    #[serde(default)]
    pub retry: RetrySpec,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
pub struct Requires {
    #[serde(default)]
    pub software: String,
    #[serde(default)]
    pub license: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct InputSpec {
    #[serde(rename = "type", default = "default_input_type")]
    pub kind: String,
    #[serde(default)]
    pub accept: Vec<String>,
    #[serde(default)]
    pub values: Vec<String>,
    #[serde(default)]
    pub required: bool,
}

fn default_input_type() -> String {
    "string".to_string()
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct RunSpec {
    pub cmd: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// 跑之前设置的环境变量（比如 ANSYS 的 license 服务器地址）
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default = "default_timeout")]
    pub timeout_sec: u64,
}

fn default_timeout() -> u64 {
    600
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
pub struct RetrySpec {
    #[serde(default)]
    pub on: Vec<String>,
    #[serde(default)]
    pub max: u32,
}

impl Adapter {
    pub fn parse(yaml: &str) -> Result<Self, String> {
        let a: Adapter = serde_yaml::from_str(yaml).map_err(|e| format!("YAML 解析失败：{e}"))?;
        a.validate()?;
        Ok(a)
    }

    pub fn from_file(path: &std::path::Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("读不到 {}：{e}", path.display()))?;
        Self::parse(&text)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty() {
            return Err("缺 id".to_string());
        }
        if !self
            .id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_')
        {
            return Err(format!("id 只能有字母数字和 . - _：{}", self.id));
        }
        if self.run.cmd.trim().is_empty() {
            return Err("缺 run.cmd".to_string());
        }
        if self.run.timeout_sec == 0 || self.run.timeout_sec > 86_400 {
            return Err("timeout_sec 要在 1 秒到 24 小时之间".to_string());
        }
        for (k, v) in &self.parse {
            regex::Regex::new(v).map_err(|e| format!("parse.{k} 不是合法正则：{e}"))?;
        }
        for name in self.inputs.keys() {
            if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return Err(format!("输入名只能用字母数字下划线：{name}"));
            }
        }
        Ok(())
    }

    /// 渲染环境变量（同样支持 `{{var}}`）。
    pub fn render_env(&self, vars: &BTreeMap<String, String>) -> BTreeMap<String, String> {
        self.run
            .env
            .iter()
            .map(|(k, v)| (k.clone(), substitute(v, vars)))
            .collect()
    }

    /// 把 `{{name}}` 换成实际值。没给值的占位符原样保留，方便报错时看见。
    pub fn render(&self, vars: &BTreeMap<String, String>) -> Vec<String> {
        self.run
            .args
            .iter()
            .map(|a| substitute(a, vars))
            .collect()
    }

    /// 按 parse 规则从输出里提取字段。提取不到就不放进结果，不臆造。
    pub fn extract(&self, text: &str) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for (k, pat) in &self.parse {
            let Ok(re) = regex::Regex::new(pat) else {
                continue;
            };
            if let Some(m) = re.captures(text).and_then(|c| c.get(1)) {
                out.insert(k.clone(), m.as_str().to_string());
            }
        }
        out
    }

    /// 该适配器能不能跑在某种系统上。os 为空表示不限。
    pub fn supports_os(&self, os: &str) -> bool {
        self.os.is_empty() || self.os.iter().any(|o| o.eq_ignore_ascii_case(os))
    }
}

fn substitute(tpl: &str, vars: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(tpl.len());
    let mut rest = tpl;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        match after.find("}}") {
            Some(end) => {
                let key = after[..end].trim();
                match vars.get(key) {
                    Some(v) => out.push_str(v),
                    None => {
                        out.push_str("{{");
                        out.push_str(key);
                        out.push_str("}}");
                    }
                }
                rest = &after[end + 2..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
id: ansys.static
display: ANSYS 静力分析
os: [windows]
requires:
  software: ANSYS 2024R2
  license: ansys-mechanical
inputs:
  model: { type: file, accept: [".stp", ".step"] }
  material: { type: enum, values: [steel, al6061] }
run:
  cmd: 'C:\ANSYS\ansys.exe'
  args: ['-b', '-i', '{{workdir}}\job.mac', '-o', '{{workdir}}\out.txt']
  timeout_sec: 7200
artifacts: ['{{workdir}}\stress.png']
parse:
  stress_max: 'MAXIMUM STRESS\s*=\s*([\d.]+)'
retry:
  on: [license_busy, network]
  max: 2
"#;

    #[test]
    fn parses_the_prd_sample() {
        let a = Adapter::parse(SAMPLE).unwrap();
        assert_eq!(a.id, "ansys.static");
        assert_eq!(a.run.timeout_sec, 7200);
        assert_eq!(a.inputs["model"].kind, "file");
        assert_eq!(a.inputs["material"].values, vec!["steel", "al6061"]);
        assert!(a.supports_os("windows"));
        assert!(!a.supports_os("linux"));
    }

    #[test]
    fn render_substitutes_known_vars_only() {
        let a = Adapter::parse(SAMPLE).unwrap();
        let mut vars = BTreeMap::new();
        vars.insert("workdir".to_string(), r"C:\work\J-1".to_string());
        vars.insert("model".to_string(), "a.stp".to_string());
        let args = a.render(&vars);
        assert_eq!(args[0], "-b");
        assert_eq!(args[1], "-i");
        assert_eq!(args[2], r"C:\work\J-1\job.mac");
        // 没给的占位符保留原样
        vars.remove("workdir");
        let args2 = a.render(&vars);
        assert!(args2[2].contains("{{workdir}}"));
    }

    #[test]
    fn env_is_rendered_like_args() {
        let y = r#"
id: a.b
run:
  cmd: run.exe
  env:
    ANSYS_LICENSE: "{{lic}}@10.0.0.5"
    PLAIN: fixed
"#;
        let a = Adapter::parse(y).unwrap();
        let mut vars = BTreeMap::new();
        vars.insert("lic".to_string(), "1055".to_string());
        let env = a.render_env(&vars);
        assert_eq!(env.get("ANSYS_LICENSE").unwrap(), "1055@10.0.0.5");
        assert_eq!(env.get("PLAIN").unwrap(), "fixed");
    }

    #[test]
    fn extract_pulls_numbers_from_output() {
        let a = Adapter::parse(SAMPLE).unwrap();
        let text = "SOLUTION DONE\nMAXIMUM STRESS = 214.6 MPa\nAT NODE 1187";
        let got = a.extract(text);
        assert_eq!(got["stress_max"], "214.6");
    }

    #[test]
    fn extract_missing_is_simply_absent() {
        let a = Adapter::parse(SAMPLE).unwrap();
        let got = a.extract("nothing useful here");
        assert!(got.is_empty());
    }

    #[test]
    fn defaults_are_sane() {
        let y = "id: x.y\nrun:\n  cmd: run.exe\n";
        let a = Adapter::parse(y).unwrap();
        assert_eq!(a.run.timeout_sec, 600);
        assert!(a.os.is_empty());
        assert!(a.supports_os("anything"));
    }

    #[test]
    fn rejects_bad_input() {
        assert!(Adapter::parse("run:\n  cmd: x\n").is_err(), "缺 id");
        assert!(Adapter::parse("id: a b\nrun:\n  cmd: x\n").is_err(), "id 有空格");
        assert!(Adapter::parse("id: a\nrun:\n  cmd: ''\n").is_err(), "空 cmd");
        assert!(
            Adapter::parse("id: a\nrun:\n  cmd: x\nparse:\n  n: '('\n").is_err(),
            "坏正则"
        );
        assert!(
            Adapter::parse("id: a\nrun:\n  cmd: x\n  timeout_sec: 0\n").is_err(),
            "超时非法"
        );
    }

    #[test]
    fn yaml_errors_are_readable() {
        let e = Adapter::parse("id: [").unwrap_err();
        assert!(e.contains("YAML 解析失败"), "{e}");
    }
}




