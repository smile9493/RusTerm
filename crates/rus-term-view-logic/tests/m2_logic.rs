use rus_term_view_logic::model::{
    AuthKind, ConnectionProfile, EnvLevel, TmuxMode, flag_emoji, profile_matches_filter,
};
use rus_term_view_logic::split_layout::{
    LayoutNode, NavDir, SplitDir, clamp_ratio, find_neighbor, layout_rects,
};
use rus_term_view_logic::tmux::{
    TmuxAction, allocate_tmux_session_name, build_new_tmux_session_command, decide_tmux_action,
    parse_tmux_sessions, resolve_picked_tmux,
};
use rus_term_view_logic::workspace::{ClosedTabStack, build_restored_tabs, sanitize_workspace};
use serde_json::json;

fn sample_profile() -> ConnectionProfile {
    ConnectionProfile {
        id: Some("11111111-2222-4333-8444-555555555555".into()),
        name: "  Prod Web  ".into(),
        host: " 192.0.2.10 ".into(),
        port: Some(2222),
        username: Some("ops".into()),
        auth_kind: AuthKind::Password,
        private_key_path: None,
        proxy_jump: None,
        tunnels: Vec::new(),
        group: Some("生产".into()),
        startup_command: Some("htop".into()),
        tmux_mode: TmuxMode::Auto,
        tmux_session: Some("web".into()),
        tmux_mouse: true,
        country_code: Some("cn".into()),
        tags: vec!["web".into(), "prod".into()],
        env_level: Some(EnvLevel::Prod),
    }
}

#[test]
fn profile_sanitize_and_filter_work() {
    let p = sample_profile().sanitized().expect("valid profile");
    assert_eq!(p.name, "Prod Web");
    assert_eq!(p.country_code.as_deref(), Some("CN"));
    assert_eq!(p.target_label(), "ops@192.0.2.10:2222");
    assert_eq!(flag_emoji(p.country_code.as_deref()), "🇨🇳");
    assert!(profile_matches_filter(&p, "PROD"));
    assert!(profile_matches_filter(&p, "cn"));
    assert!(profile_matches_filter(&p, "ops"));
    assert!(!profile_matches_filter(&p, "staging-only"));
}

#[test]
fn tmux_sanitize_mode_and_name_boundaries() {
    let mut p = sample_profile();
    p.tmux_session = Some("bad name; rm -rf".into());
    let mut p = p.sanitized().unwrap();
    assert_eq!(p.tmux_session.as_deref(), Some("rusterm"));

    p.tmux_session = Some("good-name_1.2".into());
    assert_eq!(
        p.sanitized().unwrap().tmux_session.as_deref(),
        Some("good-name_1.2")
    );
}

#[test]
fn split_remove_clamp_and_serialization_roundtrip() {
    assert_eq!(clamp_ratio(0.05), 0.15);
    assert_eq!(clamp_ratio(0.99), 0.85);
    assert_eq!(clamp_ratio(f32::NAN), 0.5);

    let tree = LayoutNode::leaf("a")
        .split_leaf("a", SplitDir::Row, "b")
        .split_leaf("b", SplitDir::Col, "c")
        .split_leaf("c", SplitDir::Row, "d");
    assert_eq!(tree.leaves(), vec!["a", "b", "c", "d"]);
    let json = serde_json::to_string(&tree).unwrap();
    assert!(json.contains("\"sessionId\""));
    let back: LayoutNode = serde_json::from_str(&json).unwrap();
    assert_eq!(back, tree);

    let collapsed = back.remove_leaf("a").and_then(|t| t.remove_leaf("b"));
    let collapsed = collapsed.unwrap();
    assert_eq!(collapsed.leaves(), vec!["c", "d"]);
    assert!(LayoutNode::leaf("x").remove_leaf("x").is_none());
}

#[test]
fn directional_navigation_uses_rect_geometry_and_does_not_wrap() {
    // 左 a、右上 b、右下 c
    let tree = LayoutNode::leaf("a")
        .split_leaf("a", SplitDir::Row, "b")
        .split_leaf("b", SplitDir::Col, "c");
    let rects = layout_rects(&tree);
    assert_eq!(find_neighbor(&rects, "a", NavDir::Right), Some("b".into()));
    assert_eq!(find_neighbor(&rects, "b", NavDir::Down), Some("c".into()));
    assert_eq!(find_neighbor(&rects, "c", NavDir::Left), Some("a".into()));
    assert_eq!(find_neighbor(&rects, "a", NavDir::Left), None);
    assert_eq!(find_neighbor(&rects, "c", NavDir::Down), None);
}

#[test]
fn legacy_workspace_formats_and_active_keys_sanitize() {
    let raw = json!({
        "version": 1,
        "activeTabIndex": 99,
        "tabs": [
            { "profile": null, "layout": { "type": "leaf", "sessionId": "bad" } },
            {
                "profile": sample_profile(),
                "layout": {
                    "type": "split",
                    "direction": "vertical",
                    "ratio": 3.0,
                    "first": { "type": "pane", "paneKey": "p1" },
                    "second": { "type": "split", "first": { "type": "leaf", "sessionId": "p2" }, "second": { "type": "leaf", "sessionId": "p3" } }
                },
                "activePaneKey": "missing-pane",
                "customTitle": "  运维标签  ",
                "tmuxTargets": { "p1": "web-1" }
            }
        ]
    });
    let ws = sanitize_workspace(&raw);
    assert_eq!(ws.tabs.len(), 1);
    assert_eq!(ws.active_tab_index, 0);
    let tab = &ws.tabs[0];
    assert_eq!(tab.layout.leaves().len(), 3);
    assert_eq!(tab.active_pane_key, tab.layout.leaves()[0]);
    assert_eq!(tab.custom_title.as_deref(), Some("运维标签"));

    let rebuilt = build_restored_tabs(&ws);
    let restored = &rebuilt[0].0;
    assert_eq!(restored.layout.leaves().len(), 3);
    assert_ne!(restored.layout.leaves()[0], "p1");
    assert_eq!(
        restored
            .tmux_targets
            .get(&restored.layout.leaves()[0])
            .map(String::as_str),
        Some("web-1")
    );
}

#[test]
fn closed_tab_stack_keeps_latest_ten_without_secrets() {
    let mut stack = ClosedTabStack::default();
    for i in 0..13 {
        stack.push(rus_term_view_logic::workspace::ClosedTabSnapshot {
            profile: sample_profile(),
            layout: LayoutNode::leaf(format!("s{i}")),
            active_pane_key: format!("s{i}"),
            custom_title: None,
            group_tag: None,
            tmux_targets: Default::default(),
        });
    }
    assert_eq!(stack.len(), 10);
    let last = stack.pop().unwrap();
    let serialized = serde_json::to_string(&last).unwrap();
    assert!(!serialized.contains("\"secret\""));
    assert!(!serialized.contains("secretEnc"));
}

#[test]
fn tmux_session_parsing_and_allocation_match_legacy() {
    let parsed = parse_tmux_sessions(
        "web 2 1\r\nother-1 1 0\nbad name\nlegacy: 3 windows (attached)\nplain: 4 windows\n",
    );
    assert_eq!(parsed.len(), 4);
    assert_eq!(parsed[0].name, "web");
    assert_eq!(parsed[2].name, "legacy");
    assert_eq!(parsed[2].attached, 1);
    assert_eq!(parsed[3].attached, 0);

    let p = sample_profile();
    assert_eq!(allocate_tmux_session_name(&p, &[]), "web");
    assert_eq!(allocate_tmux_session_name(&p, &["web".into()]), "web-2");
    assert_eq!(
        allocate_tmux_session_name(&p, &["web".into(), "web-2".into()]),
        "web-3"
    );
    assert_eq!(
        build_new_tmux_session_command("web", true),
        "tmux new-session -s web \\; set-option mouse on"
    );
}

#[test]
fn tmux_modes_and_picker_decisions_match_phase7() {
    let mut p = sample_profile();
    let other = vec![rus_term_view_logic::tmux::TmuxSessionEntry {
        name: "other".into(),
        windows: 1,
        attached: 0,
    }];

    p.tmux_mode = TmuxMode::Create;
    let act = decide_tmux_action(TmuxMode::Create, &p, "web", true, true, &other);
    assert_eq!(
        act,
        TmuxAction::Enter {
            command: "tmux new-session -A -s web".into(),
            target_name: "web".into()
        }
    );

    // auto + 已有其他会话 + 主窗格 → 询问选择；非主窗格直接新建自己的固化名
    let act = decide_tmux_action(TmuxMode::Auto, &p, "web", true, true, &other);
    assert!(matches!(act, TmuxAction::AskPick { .. }));
    let act2 = decide_tmux_action(TmuxMode::Auto, &p, "web-2", false, true, &other);
    assert!(matches!(act2, TmuxAction::Enter { .. }));

    // 未安装 tmux 回退普通 shell
    assert!(matches!(
        decide_tmux_action(TmuxMode::Auto, &p, "web", true, false, &[]),
        TmuxAction::Fallback { .. }
    ));

    assert!(resolve_picked_tmux("web", None, &p).is_none());
    assert_eq!(
        resolve_picked_tmux("web", Some(""), &p),
        Some((
            "tmux new-session -s web \\; set-option mouse on".into(),
            "web".into()
        ))
    );
    assert_eq!(
        resolve_picked_tmux("web", Some("other"), &p),
        Some(("tmux attach-session -t other".into(), "other".into()))
    );
}
