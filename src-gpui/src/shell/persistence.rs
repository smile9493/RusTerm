//! 工作区、连接与设置的原子/防抖持久化（不含密码、私钥口令、回滚或隧道监听）。

use rus_term_view_logic::model::{ConnectionProfile, new_uuid_v4};
use rus_term_view_logic::storage::{
    StoredConnection, merged_values, save_settings, save_workspace,
};

use super::ShellView;

fn set_or_clear(
    raw: &mut serde_json::Map<String, serde_json::Value>,
    key: &str,
    id: &Option<String>,
    clear: bool,
) {
    if let Some(id) = id.as_ref().filter(|s| !s.is_empty()) {
        raw.insert(key.to_string(), serde_json::Value::String(id.clone()));
    } else if clear {
        raw.remove(key);
    }
}

fn apply_binding_to_raw(
    raw: &mut serde_json::Map<String, serde_json::Value>,
    binding: &crate::dialogs_extra::ProfileSecretBinding,
) {
    let apply_refs = !binding.clear_secret
        || binding.secret_id.is_some()
        || binding.private_key_id.is_some()
        || binding.passphrase_id.is_some();
    if binding.secret_id.is_some() || binding.clear_secret {
        set_or_clear(raw, "secretId", &binding.secret_id, true);
    } else if !apply_refs && binding.private_key_id.is_none() {
        // 纯私钥编辑不动密码绑定
    }
    set_or_clear(
        raw,
        "privateKeyId",
        &binding.private_key_id,
        binding.clear_key,
    );
    if binding.private_key_id.is_some() {
        raw.remove("privateKeyPath");
    }
    set_or_clear(
        raw,
        "passphraseId",
        &binding.passphrase_id,
        binding.clear_passphrase,
    );
}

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

    pub fn upsert_profile_with_binding(
        &mut self,
        profile: ConnectionProfile,
        mut binding: crate::dialogs_extra::ProfileSecretBinding,
        apply_explicit_refs: bool,
    ) -> String {
        if self.lock_state.locked {
            self.status = "锁屏状态下禁止写入连接与凭据".into();
            return profile.stable_id();
        }
        let mut p = profile.sanitized().unwrap_or(profile);
        let pid = p.id.clone().unwrap_or_else(new_uuid_v4);
        p.id = Some(pid.clone());
        let root = self.paths.root.clone();
        if !self.vault_locked {
            if let Some(sec) = binding
                .save_new_password
                .as_deref()
                .filter(|s| !s.is_empty())
                && let Ok(c) = rus_term_vault::upsert_credential(
                    &root,
                    None,
                    &format!("{} 的密码", p.name),
                    rus_term_vault::CredentialKind::Password,
                    sec,
                )
            {
                binding.secret_id = Some(c.id);
                self.controller
                    .cache_secret(&p.stable_id(), sec.to_string());
            }
            if let Some(pp) = binding
                .save_new_passphrase
                .as_deref()
                .filter(|s| !s.is_empty())
                && let Ok(c) = rus_term_vault::upsert_credential(
                    &root,
                    None,
                    &format!("{} 的私钥口令", p.name),
                    rus_term_vault::CredentialKind::Passphrase,
                    pp,
                )
            {
                binding.passphrase_id = Some(c.id);
                self.passphrase_cache.insert(p.stable_id(), pp.to_string());
            }
        }
        if let Some(existing) = self
            .stored_connections
            .iter_mut()
            .find(|c| c.profile.id.as_deref() == Some(pid.as_str()))
        {
            let mut merged = existing
                .with_profile(p.clone())
                .with_raw_entry("secretEnc", None)
                .with_raw_entry("passphraseEnc", None);
            if apply_explicit_refs {
                for k in ["secretId", "privateKeyId", "passphraseId", "privateKeyPath"] {
                    merged = merged.with_raw_entry(k, None);
                }
                apply_binding_to_raw(merged.raw_mut(), &binding);
            }
            *existing = merged;
        } else if let Ok(json) = serde_json::to_value(&p)
            && let Some(mut obj) = json.as_object().cloned()
        {
            apply_binding_to_raw(&mut obj, &binding);
            if let Some(stored) = StoredConnection::from_raw(obj) {
                self.stored_connections.push(stored);
            }
        }
        let _ = self.persist_connections_now();
        pid
    }

    pub fn clone_profile_action(&mut self, profile_id: &str) {
        if self.lock_state.locked {
            return;
        }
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
        if self.lock_state.locked {
            self.status = "锁屏状态下禁止删除连接".into();
            return;
        }
        self.stored_connections
            .retain(|c| c.profile.id.as_deref() != Some(profile_id));
        self.controller.secrets.remove(profile_id);
        let _ = self.persist_connections_now();
        self.schedule_persist_workspace();
    }
}
