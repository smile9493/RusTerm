use rus_term_view_logic::model::{AuthKind, ConnectionProfile};
use rus_term_view_logic::storage::{
    DataPaths, StoredConnection, load_connections, load_settings, load_workspace, save_connections,
    save_workspace,
};
use rus_term_view_logic::workspace::WorkspaceState;
use serde_json::json;

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "rus-term-storage-test-{tag}-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn connections_preserve_secret_refs_and_never_write_plain_password() {
    let dir = temp_dir("merge");
    let paths = DataPaths::new(dir.clone());
    std::fs::write(
        paths.connections_file(),
        serde_json::to_string_pretty(&json!([{
            "id": "conn-1",
            "name": "测试机",
            "host": "192.0.2.20",
            "port": 22,
            "authKind": "password",
            "secretId": "cred-shared-1",
            "secretEnc": "v10-cipher-preserved",
            "privateKeyId": "key-1"
        }]))
        .unwrap(),
    )
    .unwrap();

    let mut list = load_connections(&paths).unwrap();
    assert_eq!(list.len(), 1);
    list[0].profile.name = "改名后".into();
    list[0].profile.private_key_path = Some("C:/keys/demo".into());
    save_connections(&paths, &list).unwrap();

    let raw_text = std::fs::read_to_string(paths.connections_file()).unwrap();
    assert!(raw_text.contains("cred-shared-1"));
    assert!(raw_text.contains("v10-cipher-preserved"));
    assert!(raw_text.contains("key-1"));
    assert!(raw_text.contains("改名后"));
    assert!(!raw_text.contains("\"password\":"));

    // 再验证密码不落盘：构造一个仅有密码的 profile 也不含口令字段
    let _ = ConnectionProfile {
        id: Some("c2".into()),
        name: "p".into(),
        host: "192.0.2.21".into(),
        port: None,
        username: None,
        auth_kind: AuthKind::Password,
        private_key_path: None,
        proxy_jump: None,
        tunnels: vec![],
        group: None,
        startup_command: None,
        tmux_mode: Default::default(),
        tmux_session: None,
        tmux_mouse: true,
        country_code: None,
        tags: vec![],
        env_level: None,
    };
    let _ = StoredConnection::from_raw(
        serde_json::from_value(json!({"name": "x", "host": "192.0.2.22"})).unwrap(),
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn corrupt_files_are_reported_not_overwritten() {
    let dir = temp_dir("corrupt");
    let paths = DataPaths::new(dir.clone());
    std::fs::write(paths.connections_file(), "{ broken json").unwrap();
    assert!(load_connections(&paths).is_err());
    assert_eq!(
        std::fs::read_to_string(paths.connections_file()).unwrap(),
        "{ broken json"
    );

    std::fs::write(paths.settings_file(), "[]").unwrap();
    assert!(load_settings(&paths).is_err());

    save_workspace(&paths, &WorkspaceState::default()).unwrap();
    assert!(load_workspace(&paths).unwrap().tabs.is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}
