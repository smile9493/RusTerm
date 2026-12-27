use rus_term_terminal::{
    Modifiers, MouseButton, TermHandle, TermKey, TermSize, encode_key, encode_paste,
    mouse_reporting_enabled, sgr_mouse_seq,
};

#[test]
fn key_combinations_encode_expected_sequences() {
    let none = Modifiers::default();
    let mode = Default::default();
    assert_eq!(encode_key(TermKey::Char('a'), none, mode).unwrap(), b"a");
    assert_eq!(encode_key(TermKey::Enter, none, mode).unwrap(), b"\r");
    let alt = Modifiers { alt: true, ..none };
    assert_eq!(encode_key(TermKey::Enter, alt, mode).unwrap(), b"\x1b\r");
    assert_eq!(encode_key(TermKey::Backspace, none, mode).unwrap(), b"\x7f");

    let ctrl = Modifiers { ctrl: true, ..none };
    assert_eq!(encode_key(TermKey::Char('c'), ctrl, mode).unwrap(), b"\x03");
    assert_eq!(encode_key(TermKey::Char('d'), ctrl, mode).unwrap(), b"\x04");
    assert_eq!(encode_key(TermKey::Backspace, ctrl, mode).unwrap(), b"\x08");

    assert_eq!(encode_key(TermKey::Up, none, mode).unwrap(), b"\x1b[A");
    let app_mode = rus_term_terminal::TermHandle::new(TermSize::new(80, 24)).mode();
    let app_cursor = {
        let mut t = TermHandle::new(TermSize::new(80, 24));
        t.feed(b"\x1b[?1h");
        t.mode()
    };
    assert_eq!(app_mode, mode);
    assert_eq!(
        encode_key(TermKey::Up, none, app_cursor).unwrap(),
        b"\x1bOA"
    );

    let shift = Modifiers {
        shift: true,
        ..none
    };
    assert_eq!(encode_key(TermKey::Tab, shift, mode).unwrap(), b"\x1b[Z");
    assert_eq!(encode_key(TermKey::Up, shift, mode).unwrap(), b"\x1b[1;2A");
    assert_eq!(encode_key(TermKey::F(5), none, mode).unwrap(), b"\x1b[15~");
}

#[test]
fn bracketed_paste_wraps_multiline() {
    let mut t = TermHandle::new(TermSize::new(80, 24));
    t.feed(b"\x1b[?2004h");
    assert_eq!(
        t.paste_bytes("echo hi\n"),
        b"\x1b[200~echo hi\r\x1b[201~".to_vec()
    );
    assert_eq!(encode_paste("plain", Default::default()), b"plain".to_vec());
}

#[test]
fn wide_cjk_cells_occupy_two_columns_without_drift() {
    let mut t = TermHandle::new(TermSize::new(20, 4));
    t.feed("中a文b".as_bytes());
    t.feed("".as_bytes());
    let snap = t.snapshot();
    assert_eq!(snap.cell(0, 0).unwrap().ch, '中');
    assert_eq!(snap.cell(0, 0).unwrap().width_cols, 2);
    assert!(snap.cell(0, 1).unwrap().wide_spacer);
    assert_eq!(snap.cell(0, 2).unwrap().ch, 'a');
    assert_eq!(snap.cell(0, 3).unwrap().ch, '文');
    assert!(snap.cell(0, 4).unwrap().wide_spacer);
    assert_eq!(snap.cell(0, 5).unwrap().ch, 'b');

    // 光标在第 6 列，同行追加后对齐不漂移
    t.feed("c中文d".as_bytes());
    let snap2 = t.snapshot();
    assert_eq!(snap2.cell(0, 6).unwrap().ch, 'c');
    assert_eq!(snap2.cell(0, 7).unwrap().ch, '中');
    assert!(snap2.cell(0, 8).unwrap().wide_spacer);
    assert_eq!(snap2.cell(0, 9).unwrap().ch, '文');
    assert_eq!(snap2.cell(0, 11).unwrap().ch, 'd');
}

#[test]
fn alternate_screen_roundtrip_and_scrollback() {
    let mut t = TermHandle::new(TermSize::new(20, 3));
    for i in 0..10 {
        t.feed(format!("line{i}\r\n").as_bytes());
    }
    assert_eq!(t.snapshot().cell(1, 0).unwrap().ch, 'l');
    t.scroll_lines(2);
    assert!(t.display_offset() > 0);
    t.scroll_to_bottom();
    assert_eq!(t.display_offset(), 0);

    t.feed(b"\x1b[?1049h\x1b[Halt-full");
    assert!(t.is_alt_screen());
    assert_eq!(t.snapshot().cell(0, 0).unwrap().ch, 'a');
    t.feed(b"\x1b[?1049l");
    assert!(!t.is_alt_screen());
}

#[test]
fn osc_title_osc52_and_osc7_events() {
    let mut t = TermHandle::new(TermSize::new(40, 4));
    let out = t.feed("\x1b]2;部署会话\x07".as_bytes());
    assert_eq!(out.title.as_deref(), Some("部署会话"));
    assert_eq!(t.title(), "部署会话");

    // OSC 52：默认 OnlyCopy 写剪贴板，不允许读剪贴板回写 PTY
    let store = t.feed(b"\x1b]52;c;aGVsbG8=\x07");
    assert_eq!(store.clipboard_copy.as_deref(), Some("hello"));
    assert!(store.pty_write.is_empty());
    let load = t.feed(b"\x1b]52;c;?\x07");
    assert!(load.pty_write.is_empty());

    let cwd = t.feed(b"\x1b]7;file://localhost/home/test\x07");
    assert_eq!(cwd.cwd.as_deref(), Some("/home/test"));
    let split = t.feed(b"\x1b]7;file://h/srv/app");
    assert_eq!(split.cwd, None);
    let end = t.feed(b"\x1b\\");
    assert_eq!(end.cwd.as_deref(), Some("/srv/app"));
}

#[test]
fn mouse_sgr_and_local_selection() {
    let seq = sgr_mouse_seq(MouseButton::Left, 4, 2, true, Default::default(), false);
    assert_eq!(seq, b"\x1b[<0;5;3M");
    let seq_up = sgr_mouse_seq(MouseButton::WheelUp, 0, 0, true, Default::default(), false);
    assert_eq!(seq_up, b"\x1b[<64;1;1M");
    assert!(!mouse_reporting_enabled(Default::default()));

    let mut t = TermHandle::new(TermSize::new(20, 4));
    t.feed(b"select me here");
    t.start_selection(0, 0);
    t.update_selection(8, 0);
    assert_eq!(t.selection_text().as_deref(), Some("select me"));
}
