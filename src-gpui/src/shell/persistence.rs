//! 工作区、连接与设置的原子/防抖持久化（不含密码、私钥口令、回滚或隧道监听）。

use rus_term_view_logic::model::{ConnectionProfile, new_uuid_v4};
use rus_term_view_logic::storage::{
    StoredConnection, merged_values, save_settings, save_workspace,
};

use super::ShellView;

impl ShellView {
    pub fn schedule_persist_workspace(&self) {
        let ws = self.tabs.to_workspace_state();
        self.storage.queue(self.paths.workspace_file(), &ws);
    }

    pub fn persist_workspace_now(&mut self) -> Result<(), String> {
        let ws = self.tabs.to_workspace_state();
        save_workspace(&self.paths, &ws).map_err(|e| e.to_string())
    }

    pub fn persist_settings_now(&self) {
        if let Err(err) = save_settings(&self.paths, &self.settings) {
            tracing::warn!("settings.json 写入失败: {err}");
        }
    }

    pub fn persist_connections_now(&mut self) -> Result<(), String> {
        if self.connections_readonly {
            return Err("connections.json 此前读取损坏，禁止覆盖原文件".into());
        }
        self.storage.queue(
            self.paths.connections_file(),
            &merged_values(&self.stored_connections),
        );
        self.connections_dirty = false;
        Ok(())
    }

    /// 保存或更新连接配置。凭据引用字段（secretId/privateKeyId 等）保留原 raw 对象；克隆则生成新 UUID 且不复制凭据。
    pub fn upsert_profile(&mut self, profile: ConnectionProfile, secret: Option<String>) -> String {
        let mut p = profile.sanitized().unwrap_or(profile);
        let pid = p.id.clone().unwrap_or_else(new_uuid_v4);
        p.id = Some(pid.clone());
        if let Some(sec) = secret.filter(|s| !s.is_empty()) {
            self.controller.cache_secret(&p.stable_id(), sec);
        }
        if let Some(existing) = self
            .stored_connections
            .iter_mut()
            .find(|c| c.profile.id.as_deref() == Some(pid.as_str()))
        {
            let merged = existing.with_profile(p.clone());
            *existing = merged;
        } else {
            if let Ok(json) = serde_json::to_value(&p)
                && let Some(obj) = json.as_object().cloned()
                && let Some(stored) = StoredConnection::from_raw(obj)
            {
                self.stored_connections.push(stored);
            }
        }
        let _ = self.persist_connections_now();
        pid
    }

    pub fn clone_profile_action(&mut self, profile_id: &str) {
        let Some(src) = self
            .stored_connections
            .iter()
            .find(|c| c.profile.id.as_deref() == Some(profile_id))
            .cloned()
        else {
            return;
        };
        let new_id = new_uuid_v4();
        let stripped = src.clone_without_secrets(new_id.clone());
        let mut p = stripped.profile.clone();
        p.id = Some(new_id);
        p.name = format!("{} 副本", p.name);
        if let Some(np) = p.sanitized() {
            p = np;
        }
        // 重新构建纯净的非密 raw（去掉旧 secret 字段）。
        if let Ok(val) = serde_json::to_value(&p)
            && let Some(obj) = val.as_object().cloned()
            && let Some(clean_stored) = StoredConnection::from_raw(obj)
        {
            self.stored_connections.push(clean_stored);
        }
        let _ = self.persist_connections_now();
    }

    pub fn delete_profile_action(&mut self, profile_id: &str) {
        self.stored_connections
            .retain(|c| c.profile.id.as_deref() != Some(profile_id));
        self.controller.secrets.remove(profile_id);
        let _ = self.persist_connections_now();
        self.schedule_persist_workspace();
    }
}
