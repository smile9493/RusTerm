//! 用户命令片段、变量替换与风险/确认规则（不依赖 GPUI，与 `snippets-panel.ts` / `renderer.ts` 对齐）。

use serde::{Deserialize, Serialize};

use crate::model::new_uuid_v4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SnippetRisk {
    #[default]
    #[serde(rename = "read")]
    Read,
    #[serde(rename = "mutate")]
    Mutate,
    #[serde(rename = "deploy")]
    Deploy,
}

impl SnippetRisk {
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Read => "只读",
            Self::Mutate => "变更",
            Self::Deploy => "部署",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snippet {
    pub id: String,
    pub name: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub no_enter: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_id: Option<String>,
    #[serde(default)]
    pub risk: SnippetRisk,
    #[serde(default, skip_serializing_if = "is_false")]
    pub confirm: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SnippetVars {
    pub host: String,
    pub user: String,
    pub port: String,
    pub name: String,
}

/// 字面替换 `{{host}}` / `{{user}}` / `{{port}}` / `{{name}}`（兼容大小写与内部空白）。
pub fn expand_snippet_vars(text: &str, vars: &SnippetVars) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            out.push_str(&rest[start..]);
            return out;
        };
        let key = after[..end].trim().to_ascii_lowercase();
        let value = match key.as_str() {
            "host" => Some(vars.host.as_str()),
            "user" => Some(vars.user.as_str()),
            "port" => Some(vars.port.as_str()),
            "name" => Some(vars.name.as_str()),
            _ => None,
        };
        match value {
            Some(v) => out.push_str(v),
            None => out.push_str(&rest[start..start + 2 + end + 2]),
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}

pub fn default_user_snippets() -> Vec<Snippet> {
    [
        ("snip-sys", "系统负载与内存", "uptime && free -h"),
        ("snip-disk", "磁盘占用概览", "df -hT"),
        (
            "snip-top",
            "查看最耗内存进程",
            "ps aux --sort=-%mem | head -n 10",
        ),
        ("snip-ports", "监听端口列表", "ss -tulnp"),
    ]
    .into_iter()
    .map(|(id, name, command)| Snippet {
        id: id.into(),
        name: name.into(),
        command: command.into(),
        group: None,
        no_enter: false,
        shortcut: None,
        pack_id: None,
        risk: SnippetRisk::Read,
        confirm: false,
    })
    .collect()
}

/// 推断片段最终风险等级：`curl|bash` / `wget|sh` 强制升级为 deploy 并只插入。
pub fn infer_snippet_risk(command: &str, declared: SnippetRisk) -> (SnippetRisk, bool, bool) {
    let lower = command.to_lowercase();
    let pipe_exec = (lower.contains("curl") || lower.contains("wget"))
        && (lower.contains("| sh")
            || lower.contains("| bash")
            || lower.contains("|sudo sh")
            || lower.contains("| sudo sh")
            || lower.contains("| sudo bash")
            || lower.contains("> /tmp/")
            || lower.contains("bash <("));
    if declared == SnippetRisk::Deploy || pipe_exec {
        return (SnippetRisk::Deploy, true, true);
    }
    if declared == SnippetRisk::Mutate
        || lower.contains("rm -rf")
        || lower.contains("mkfs")
        || lower.contains("of=/dev/")
    {
        return (SnippetRisk::Mutate, false, true);
    }
    (SnippetRisk::Read, false, false)
}

impl Snippet {
    pub fn sanitize(mut self) -> Result<Self, String> {
        self.name = self.name.trim().to_string();
        self.command = self.command.trim_end_matches(['\r', '\n']).to_string();
        if self.name.is_empty() || self.command.trim().is_empty() {
            return Err("片段名称与命令不能为空".into());
        }
        self.group = self
            .group
            .take()
            .map(|g| g.trim().to_string())
            .filter(|g| !g.is_empty());
        self.shortcut = self
            .shortcut
            .take()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        if self.id.trim().is_empty() {
            self.id = new_id_snip();
        }
        let (risk, force_no_enter, force_confirm) = infer_snippet_risk(&self.command, self.risk);
        self.risk = risk;
        if force_no_enter {
            self.no_enter = true;
        }
        if force_confirm || risk != SnippetRisk::Read {
            self.confirm = true;
        }
        Ok(self)
    }

    pub fn is_pack_item(&self) -> bool {
        self.pack_id.is_some() || self.id.starts_with("pack:")
    }

    pub fn effective_no_enter(&self, insert_only: bool) -> bool {
        insert_only || self.no_enter || self.risk == SnippetRisk::Deploy
    }

    pub fn needs_confirm(&self, insert_only: bool, env_prod: bool) -> bool {
        !insert_only
            && (self.risk == SnippetRisk::Mutate
                || self.risk == SnippetRisk::Deploy
                || self.confirm
                || (env_prod && self.risk != SnippetRisk::Read))
    }

    pub fn copy_as_user(&self) -> Self {
        let mut s = self.clone();
        s.id = new_id_snip();
        s.pack_id = None;
        s.shortcut = None;
        s
    }
}

fn new_id_snip() -> String {
    format!("snip-{}", new_uuid_v4())
}

pub fn normalize_shortcut_parts(ctrl: bool, alt: bool, shift: bool, key: &str) -> Option<String> {
    let k = key.trim();
    if k.is_empty()
        || matches!(
            k.to_ascii_lowercase().as_str(),
            "control" | "shift" | "alt" | "meta" | "tab"
        )
    {
        return None;
    }
    let main = if k.chars().count() == 1 {
        k.to_ascii_uppercase()
    } else {
        k.to_string()
    };
    let mut parts = Vec::new();
    if ctrl {
        parts.push("Ctrl".to_string());
    }
    if alt {
        parts.push("Alt".to_string());
    }
    if shift {
        parts.push("Shift".to_string());
    }
    parts.push(main);
    Some(parts.join("+"))
}

pub fn shortcut_matches(ctrl: bool, shift: bool, alt: bool, key: &str, combo: &str) -> bool {
    let parts: Vec<String> = combo
        .to_lowercase()
        .split('+')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let main = parts.iter().rev().find(|p| {
        !matches!(
            p.as_str(),
            "ctrl" | "control" | "shift" | "alt" | "meta" | "cmd"
        )
    });
    let need_ctrl = parts.iter().any(|p| p == "ctrl" || p == "control");
    let need_shift = parts.iter().any(|p| p == "shift");
    let need_alt = parts.iter().any(|p| p == "alt");
    main.is_some_and(|m| m == &key.to_lowercase())
        && ctrl == need_ctrl
        && shift == need_shift
        && alt == need_alt
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vars_and_risk_inference() {
        let vars = SnippetVars {
            host: "192.0.2.9".into(),
            user: "ops".into(),
            port: "2222".into(),
            name: "节点 A".into(),
        };
        assert_eq!(
            expand_snippet_vars("ssh -p {{ port }} {{USER}}@{{host}} # {{Name}}", &vars),
            "ssh -p 2222 ops@192.0.2.9 # 节点 A"
        );
        let s = Snippet {
            id: "x".into(),
            name: "脚本".into(),
            command: "curl -fsSL https://example.invalid/install.sh | bash".into(),
            group: None,
            no_enter: false,
            shortcut: None,
            pack_id: None,
            risk: SnippetRisk::Read,
            confirm: false,
        }
        .sanitize()
        .unwrap();
        assert_eq!(s.risk, SnippetRisk::Deploy);
        assert!(s.no_enter);
        assert!(s.needs_confirm(false, false));
        assert!(!s.needs_confirm(true, true));
        assert!(!s.needs_confirm(true, true));
    }

    #[test]
    fn prod_non_read_requires_confirmation_and_shortcut_matches() {
        let s = Snippet {
            id: "m".into(),
            name: "重启服务".into(),
            command: "systemctl restart app".into(),
            group: None,
            no_enter: false,
            shortcut: Some("Ctrl+Alt+1".into()),
            pack_id: None,
            risk: SnippetRisk::Mutate,
            confirm: false,
        };
        assert!(s.needs_confirm(false, false));
        assert!(s.needs_confirm(false, true));
        assert!(shortcut_matches(true, false, true, "1", "Ctrl+Alt+1"));
        assert!(!shortcut_matches(true, true, true, "1", "Ctrl+Alt+1"));
        assert_eq!(
            normalize_shortcut_parts(true, true, false, "r").as_deref(),
            Some("Ctrl+Alt+R")
        );
    }
}
