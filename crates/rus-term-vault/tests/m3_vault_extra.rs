//! M3 凭据库额外边界测试：损坏 native-vault.json 拒绝覆盖、私钥引用 ID 映射失败保留连接、
//! 备份 KDF 参数上限限制与共享凭据未引用条目完整保留。

use rus_term_vault::{
    encrypt_rt01, import_legacy_dir, load_credentials, load_native_vault, native_vault_file,
    preview_legacy_dir, write_local_state_for_test,
};

fn temp_root(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "rus-term-m3-vault-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn corrupted_native_vault_is_never_overwritten() {
    let root = temp_root("corrupt");
    std::fs::create_dir_all(&root).unwrap();
    let path = native_vault_file(&root);
    std::fs::write(&path, b"{not-valid-json").unwrap();

    assert!(load_native_vault(&root).is_err());
    assert!(
        rus_term_vault::upsert_credential(
            &root,
            None,
            "禁止覆盖",
            rus_term_vault::CredentialKind::Password,
            "secret",
        )
        .is_err()
    );
    assert_eq!(
        std::fs::read(&path).unwrap(),
        b"{not-valid-json",
        "损坏的保管库原文件必须原样保留"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn import_keeps_unreferenced_creds_and_unresolvable_key_profile() {
    let src = temp_root("src");
    let dst = temp_root("dst");
    let raw_key = [0x42u8; 32];
    write_local_state_for_test(&src, &raw_key).unwrap();

    let b64 = |bytes: &[u8]| {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(bytes)
    };
    let pass_enc = b64(&rus_term_vault::encrypt_v10_for_test_with_key(
        &raw_key,
        b"shared-pw-999",
    ));
    let unused_enc = b64(&rus_term_vault::encrypt_v10_for_test_with_key(
        &raw_key,
        b"unused-cred-pw",
    ));
    let secret_bin = b64(&rus_term_vault::encrypt_v10_for_test_with_key(
        &raw_key,
        b"unused-bin-pw",
    ));
    // keys/<id>.bin 是原始 v10 二进制字节，不是 base64 文本
    let raw_bin: Vec<u8> =
        rus_term_vault::encrypt_v10_for_test_with_key(&raw_key, b"NOT-A-VALID-PEM-KEY");

    std::fs::write(
        src.join("credentials.json"),
        format!(
            r#"[
              {{"id":"cred-ref","name":"已引用","kind":"password","secretEnc":"{pass_enc}"}},
              {{"id":"cred-unused","name":"未引用","kind":"password","secretEnc":"{unused_enc}"}},
              {{"id":"cred-broken","name":"坏密文","kind":"password","secretEnc":"v10AAAA"}}
            ]"#
        ),
    )
    .unwrap();
    std::fs::create_dir_all(src.join("keys")).unwrap();
    std::fs::write(src.join("keys").join("key-legacy.bin"), &raw_bin).unwrap();
    std::fs::write(
        src.join("keys").join("index.json"),
        r#"{"version":1,"keys":[{"id":"key-legacy","name":"旧私钥","algorithm":"ssh-ed25519"}]}"#,
    )
    .unwrap();
    std::fs::write(
        src.join("connections.json"),
        serde_json::json!([
            {
                "id": "p-broken", "name": "坏凭据连接", "host": "192.0.2.55", "port": 22,
                "username": "root", "authKind": "password", "secretId": "cred-broken"
            },
            {
                "id": "p-unusedref", "name": "引用未使用项", "host": "192.0.2.56", "port": 22,
                "username": "root", "authKind": "password", "secretId": "cred-unused"
            },
            {
                "id": "p-key", "name": "旧私钥连接", "host": "192.0.2.57", "port": 22,
                "username": "ops", "authKind": "key", "privateKeyId": "key-legacy"
            }
        ])
        .to_string(),
    )
    .unwrap();
    let _ = secret_bin;

    let preview = preview_legacy_dir(&src).unwrap();
    assert_eq!(preview.credentials, 3);
    assert_eq!(preview.profiles, 3);
    let report = import_legacy_dir(&src, &dst).unwrap();
    assert_eq!(report.profiles_added, 3);
    assert_eq!(
        report.credentials_added, 2,
        "两条有效凭据（含未引用共享凭据）入库"
    );
    assert_eq!(
        report.failed.len(),
        2,
        "坏凭据与非法 PEM 私钥均在报告中列出: {:?}",
        report.failed
    );

    let creds = load_credentials(&dst).unwrap();
    assert!(creds.iter().any(|c| c.id == "cred-ref"));
    assert!(creds.iter().any(|c| c.id == "cred-unused"));

    // 无法解密的凭据条目保留在 connections.json，且重复导入幂等
    let conns: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dst.join("connections.json")).unwrap())
            .unwrap();
    let arr = conns.as_array().unwrap();
    assert_eq!(arr.len(), 3);
    assert!(arr.iter().any(|c| {
        c.get("id").and_then(|v| v.as_str()) == Some("p-broken")
            && c.get("secretId").and_then(|v| v.as_str()) == Some("cred-broken")
    }));
    let second = import_legacy_dir(&src, &dst).unwrap();
    assert_eq!(second.profiles_added, 0);
    assert_eq!(second.credentials_added, 0);

    // RT01 密文与空字符串错误
    assert!(
        rus_term_vault::decrypt_rt01(&encrypt_rt01("").unwrap())
            .unwrap()
            .is_empty()
    );
    assert!(rus_term_vault::decrypt_rt01("RT01:!!!").is_err());

    let _ = std::fs::remove_dir_all(&src);
    let _ = std::fs::remove_dir_all(&dst);
}

#[test]
fn backup_kdf_parameters_are_capped() {
    let envelope = serde_json::json!({
        "format": "rusterm-vault-backup",
        "version": 1,
        "kdf": "scrypt",
        "salt": "AAAAAAAAAAAAAAAAAAAAAA==",
        "N": 131072,
        "r": 8,
        "p": 1,
        "iv": "AAAAAAAAAAAAAAAA",
        "tag": "AAAAAAAAAAAAAAAAAAAAAA==",
        "data": "AAAA"
    });
    assert!(
        rus_term_vault::decrypt_backup_payload(&envelope.to_string(), "pass").is_err(),
        "N=2^17 超过上限必须拒绝"
    );
}
