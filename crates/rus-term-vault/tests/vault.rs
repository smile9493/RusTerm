//! rus-term-vault 单元测试：DPAPI、Node v10 互操作、备份互操作与密钥去重。

use std::process::Command;

use rus_term_vault::*;

fn temp_root(tag: &str) -> std::path::PathBuf {
    let dir =
        std::env::temp_dir().join(format!("rus-term-vault-test-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn node_available() -> bool {
    Command::new("node")
        .arg("-v")
        .output()
        .is_ok_and(|o| o.status.success())
}

#[test]
fn dpapi_rt01_roundtrip_and_integrity() {
    let plain = "密码p@ss-Ctrl+Shift+D/E-测试";
    let enc = encrypt_rt01(plain).unwrap();
    assert!(enc.starts_with("RT01:"));
    assert_eq!(decrypt_rt01(&enc).unwrap(), plain);
    assert_ne!(
        encrypt_rt01(plain).unwrap(),
        enc,
        "DPAPI 每次加密随机盐不同"
    );
    let mut bad = enc.clone().into_bytes();
    let last = bad.len() - 1;
    bad[last] = if bad[last] == b'A' { b'B' } else { b'A' };
    assert!(decrypt_rt01(std::str::from_utf8(&bad).unwrap()).is_err());
}

#[test]
fn node_v10_credential_and_backup_interop() {
    if !node_available() {
        eprintln!("node 不在 PATH，跳过跨语言测试");
        return;
    }
    let src = temp_root("src");
    let dst = temp_root("dst");
    let key_hex = "11".repeat(32);
    write_local_state_for_test(&src, &hex_to_32(&key_hex)).unwrap();

    // 1) Node 生成 credentials.json（v10 base64）和 Enc 备份文件。
    let script = r#"
const fs = require('fs');
const crypto = require('crypto');
const [dir, keyHex] = process.argv.slice(1);
const key = Buffer.from(keyHex, 'hex');
function encB64(text) {
  const iv = crypto.randomBytes(12);
  const c = crypto.createCipheriv('aes-256-gcm', key, iv);
  const body = Buffer.concat([c.update(Buffer.from(text, 'utf8')), c.final(), c.getAuthTag()]);
  return Buffer.concat([Buffer.from('v10'), iv, body]).toString('base64');
}
fs.writeFileSync(dir + '/credentials.json', JSON.stringify([
  { id: 'cred-1', name: '生产密码', kind: 'password', secretEnc: encB64('prod-pass-123') },
  { id: 'cred-2', name: '密钥口令', kind: 'passphrase', secretEnc: encB64('pem-pass-456') }
], null, 2));
fs.writeFileSync(dir + '/connections.json', JSON.stringify([
  { id: 'prof-1', name: 'prod-a', host: '192.0.2.10', port: 22, username: 'root', authKind: 'password', secretId: 'cred-1', envLevel: 'prod' },
  { id: 'prof-2', name: 'inline-b', host: '192.0.2.11', port: 22, authKind: 'password', secretEnc: encB64('inline-pass') }
], null, 2));
const payload = { keys: [], credentials: [{ id: 'bk-c1', name: '备份密码', kind: 'password', secret: 'from-node-backup' }], profiles: [] };
const salt = crypto.randomBytes(16);
const N = 16384, r = 8, p = 1;
const dk = crypto.scryptSync(Buffer.from('backup-pass', 'utf8'), salt, 32, { N, r, p, maxmem: 64 * 1024 * 1024 });
const iv = crypto.randomBytes(12);
const cipher = crypto.createCipheriv('aes-256-gcm', dk, iv);
const ct = Buffer.concat([cipher.update(Buffer.from(JSON.stringify(payload), 'utf8')), cipher.final()]);
fs.writeFileSync(dir + '/node-backup.json', JSON.stringify({
  format: 'rusterm-vault-backup', version: 1, kdf: 'scrypt',
  salt: salt.toString('base64'), N, r, p,
  iv: iv.toString('base64'), tag: cipher.getAuthTag().toString('base64'), data: ct.toString('base64')
}, null, 2));
"#;
    let status = Command::new("node")
        .arg("-e")
        .arg(script)
        .arg(&src)
        .arg(&key_hex)
        .status()
        .unwrap();
    assert!(status.success());

    let preview = preview_legacy_dir(&src).unwrap();
    assert_eq!(preview.profiles, 2);
    assert_eq!(preview.credentials, 2);
    assert!(preview.local_state_present);

    // 源目录快照哈希，导入后验证零写入。
    let before = std::fs::read(src.join("credentials.json")).unwrap();
    let report = import_legacy_dir(&src, &dst).unwrap();
    assert_eq!(report.profiles_added, 2);
    assert_eq!(
        report.credentials_added, 3,
        "2 条共享凭据 + 1 条内联密码凭据"
    );
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(before, std::fs::read(src.join("credentials.json")).unwrap());

    let c1 = load_credentials(&dst)
        .unwrap()
        .into_iter()
        .find(|c| c.id == "cred-1")
        .unwrap();
    assert_eq!(
        decrypt_credential_secret(&c1).unwrap().as_str(),
        "prod-pass-123"
    );
    assert!(c1.secret_enc.starts_with("RT01:"));

    // 重复导入幂等
    let again = import_legacy_dir(&src, &dst).unwrap();
    assert_eq!(again.profiles_added, 0);
    assert_eq!(load_credentials(&dst).unwrap().len(), 3);

    // 2) 解密 Node 备份
    let node_bk = std::fs::read_to_string(src.join("node-backup.json")).unwrap();
    let payload = decrypt_backup_payload(&node_bk, "backup-pass").unwrap();
    assert_eq!(payload.credentials[0].secret, "from-node-backup");
    assert!(decrypt_backup_payload(&node_bk, "wrong-pass").is_err());

    // 3) Rust 加密备份 -> Node 解密
    let rust_env = encrypt_backup_payload(&payload, "rust-pass-99").unwrap();
    let check_script = r#"
const fs = require('fs'), crypto = require('crypto');
const env = JSON.parse(fs.readFileSync(process.argv[1], 'utf8'));
const key = crypto.scryptSync(Buffer.from('rust-pass-99', 'utf8'), Buffer.from(env.salt, 'base64'), 32, { N: env.N, r: env.r, p: env.p, maxmem: 64 * 1024 * 1024 });
const d = crypto.createDecipheriv('aes-256-gcm', key, Buffer.from(env.iv, 'base64'));
d.setAuthTag(Buffer.from(env.tag, 'base64'));
const out = Buffer.concat([d.update(Buffer.from(env.data, 'base64')), d.final()]);
const p = JSON.parse(out.toString('utf8'));
if (p.credentials[0].secret !== 'from-node-backup') process.exit(2);
"#;
    let env_path = src.join("rust-backup.json");
    std::fs::write(&env_path, rust_env).unwrap();
    let ok = Command::new("node")
        .arg("-e")
        .arg(check_script)
        .arg(&env_path)
        .status()
        .unwrap();
    assert!(ok.success());

    let _ = std::fs::remove_dir_all(&src);
    let _ = std::fs::remove_dir_all(&dst);
}

fn hex_to_32(hex: &str) -> [u8; 32] {
    let mut out = [0u8; 32];
    for (i, chunk) in hex.as_bytes().chunks(2).enumerate() {
        out[i] = u8::from_str_radix(std::str::from_utf8(chunk).unwrap(), 16).unwrap();
    }
    out
}

#[test]
fn profile_secret_lookup_and_usage_guard() {
    let root = temp_root("lookup");
    let cred =
        upsert_credential(&root, None, "共享 A", CredentialKind::Password, "s3cr3t").unwrap();
    assert_eq!(
        cred.id,
        upsert_credential(
            &root,
            None,
            "另一个名字",
            CredentialKind::Password,
            "s3cr3t"
        )
        .unwrap()
        .id
    );

    let conns = serde_json::json!([
        { "id": "p1", "name": "节点1", "host": "192.0.2.1", "secretId": cred.id }
    ]);
    std::fs::write(
        root.join("connections.json"),
        serde_json::to_vec(&conns).unwrap(),
    )
    .unwrap();
    let raw = conns[0].as_object().unwrap().clone();
    assert_eq!(
        decrypt_profile_secret(&root, &raw, SecretSlot::Password)
            .unwrap()
            .as_str(),
        "s3cr3t"
    );
    assert!(
        delete_credential(&root, &cred.id).is_err(),
        "被引用凭据禁止删除"
    );
    assert_eq!(
        credential_usage(&root, &cred.id).unwrap(),
        vec!["节点1".to_string()]
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn in_memory_keygen_encrypted_public_and_usage_guard() {
    let root = temp_root("keygen");
    let (meta, pub_line) = generate_key_pair(
        &root,
        GeneratedKeyKind::Ed25519,
        "运维密钥",
        Some("kp-pass-123"),
    )
    .unwrap();
    assert!(pub_line.starts_with("ssh-ed25519 "));
    assert!(meta.encrypted);
    assert!(meta.fingerprint.starts_with("SHA256:"));

    // 不提供口令时私钥保持加密、公钥派生报错；提供口令后可导出公钥与解出明文 PEM。
    assert!(export_public_key(&root, &meta.id, None).is_err());
    let exported_pub = export_public_key(&root, &meta.id, Some("kp-pass-123")).unwrap();
    assert_eq!(exported_pub.trim(), pub_line.trim());
    assert!(export_public_key(&root, &meta.id, Some("wrong")).is_err());
    let pem = read_key_pem(&root, &meta.id, Some("kp-pass-123")).unwrap();
    let parsed = ssh_key::PrivateKey::from_openssh(&pem).unwrap();
    assert!(!parsed.is_encrypted());

    let renamed = rename_key(&root, &meta.id, "新名字").unwrap();
    assert_eq!(renamed.name, "新名字");

    // 被连接引用时拒绝删除并返回 usedBy。
    let conns = serde_json::json!([
        { "id": "p9", "name": "生产节点9", "host": "192.0.2.9", "privateKeyId": meta.id }
    ]);
    std::fs::write(
        root.join("connections.json"),
        serde_json::to_vec(&conns).unwrap(),
    )
    .unwrap();
    let err = delete_key(&root, &meta.id).unwrap_err();
    assert!(matches!(err, VaultError::InUse(_)));
    assert!(err.to_string().contains("生产节点9"));

    std::fs::write(root.join("connections.json"), b"[]").unwrap();
    delete_key(&root, &meta.id).unwrap();
    assert!(list_keys(&root).unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn restore_backup_rollback_on_invalid_payload() {
    let root = temp_root("rollback");
    let cred = upsert_credential(&root, None, "已有", CredentialKind::Password, "keep-me").unwrap();
    let conns = serde_json::json!([
        { "id": "p1", "name": "原连接", "host": "192.0.2.1", "secretId": cred.id }
    ]);
    std::fs::write(
        root.join("connections.json"),
        serde_json::to_vec_pretty(&conns).unwrap(),
    )
    .unwrap();
    let before_conns = std::fs::read(root.join("connections.json")).unwrap();
    let before_vault = std::fs::read(native_vault_file(&root)).unwrap_or_default();
    let before_creds = std::fs::read(root.join("credentials.json")).unwrap_or_default();

    let bad_payload = BackupPayload {
        keys: vec![BackupKey {
            id: "k-bad".into(),
            name: "损坏密钥".into(),
            source_file_name: String::new(),
            pem: "not a pem key".into(),
        }],
        credentials: vec![BackupCredential {
            id: "c-new".into(),
            name: "备份凭据".into(),
            kind: CredentialKind::Password,
            secret: "should-not-persist".into(),
        }],
        profiles: vec![BackupProfile {
            id: "p-new".into(),
            name: "新导入连接".into(),
            host: "198.51.100.7".into(),
            port: Some(22),
            username: Some("ops".into()),
            auth_kind: "password".into(),
            group: None,
            private_key_id: None,
            secret_id: Some("c-new".into()),
            passphrase_id: None,
        }],
    };
    assert!(restore_backup_payload(&root, &bad_payload).is_err());
    assert_eq!(
        std::fs::read(root.join("connections.json")).unwrap(),
        before_conns
    );
    assert_eq!(
        std::fs::read(root.join("credentials.json")).unwrap_or_default(),
        before_creds
    );
    assert_eq!(
        std::fs::read(native_vault_file(&root)).unwrap_or_default(),
        before_vault
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn ssh_config_aliases_and_deploy_script_safety() {
    let root = temp_root("sshconfig");
    let ssh_dir = root.join(".ssh");
    std::fs::create_dir_all(&ssh_dir).unwrap();
    let cfg = ssh_dir.join("config");
    std::fs::write(
        &cfg,
        "Host *\n  ServerAliveInterval 30\nHost web-prod\n  HostName 198.51.100.20\n  User ops\n  Port 2222\n  IdentityFile ~/.ssh/id_ed25519\nHost bastion dev\n  HostName 192.0.2.44\n  ProxyJump jump@203.0.113.1\n",
    )
    .unwrap();
    let existing = vec![(
        "p-web".to_string(),
        "Web".to_string(),
        "web-prod".to_string(),
    )];
    let aliases = parse_ssh_config_file(&cfg, &root, &existing);
    assert_eq!(aliases.len(), 3);
    let web = aliases.iter().find(|a| a.alias == "web-prod").unwrap();
    assert_eq!(web.host_name, "198.51.100.20");
    assert_eq!(web.user, "ops");
    assert_eq!(web.port, 2222);
    assert!(web.identity_files[0].ends_with("id_ed25519"));
    assert_eq!(web.matched_profile_id.as_deref(), Some("p-web"));
    assert!(aliases.iter().any(|a| a.alias == "dev"));

    let (ed_meta, real_pub) =
        generate_key_pair(&root, GeneratedKeyKind::Ed25519, "deploy", None).unwrap();
    let _ = ed_meta;
    let pub_line = real_pub.as_str();
    let script = build_deploy_command(pub_line).unwrap();
    assert!(script.contains("authorized_keys"));
    assert!(script.contains(DEPLOY_OK_MARKER));
    assert!(build_deploy_command("echo pwned").is_err());
    let _ = std::fs::remove_dir_all(&root);
}
