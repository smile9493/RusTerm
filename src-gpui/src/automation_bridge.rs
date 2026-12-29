//! 非抢占实机验收专用进程内输入桥（仅在设置 `RUS_TERM_AUTOMATION=1` 时启用）。
//!
//! 通过仅监听 `127.0.0.1` 的本地 TCP 接收 JSON 行指令，在 GPUI 前台直接调用
//! `Window::dispatch_event` 与文本上屏接口派发鼠标、键盘事件，绝不移动物理光标、
//! 不调用 `SetForegroundWindow`。

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;

use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PlatformInput, Point, px,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[repr(C)]
struct WinPoint {
    x: i32,
    y: i32,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn ScreenToClient(hwnd: *mut core::ffi::c_void, lp_point: *mut WinPoint) -> i32;
}

#[derive(Debug, Deserialize)]
struct Command {
    #[serde(default)]
    op: String,
    #[serde(default)]
    x: f64,
    #[serde(default)]
    y: f64,
    #[serde(default)]
    hwnd: u64,
    #[serde(default)]
    text: String,
    #[serde(default)]
    key: String,
    #[serde(default)]
    count: u32,
    #[serde(default)]
    ctrl: bool,
    #[serde(default)]
    shift: bool,
}

fn reply_line(stream: &mut TcpStream, v: Value) {
    let mut s = v.to_string();
    s.push('\n');
    let _ = stream.write_all(s.as_bytes());
}

fn run_command_on_window(cmd: &Command, win_handle: AnyWindowHandle, app: &mut App) -> Value {
    let res = app.update_window(win_handle, |_, window, app| {
        let scale = window.scale_factor().max(0.1);
        let (cx_pos, cy_pos) = if cmd.hwnd != 0 {
            let mut pt = WinPoint {
                x: cmd.x as i32,
                y: cmd.y as i32,
            };
            unsafe { ScreenToClient(cmd.hwnd as *mut core::ffi::c_void, &mut pt) };
            (pt.x as f64, pt.y as f64)
        } else {
            (cmd.x, cmd.y)
        };
        let local = Point {
            x: px(cx_pos as f32 / scale),
            y: px(cy_pos as f32 / scale),
        };
        match cmd.op.as_str() {
            "click" => {
                let dirty = window.invalidator_is_dirty_check();
                if dirty {
                    window.draw(app).clear(app);
                }
                let hit = window.hit_test_at(local);
                eprintln!(
                    "[bridge] click local=({},{}) hits={:?} dirty={}",
                    local.x, local.y, hit, dirty
                );
                window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position: local,
                        pressed_button: None,
                        modifiers: Modifiers::default(),
                    }),
                    app,
                );
                window.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        button: MouseButton::Left,
                        position: local,
                        modifiers: Modifiers::default(),
                        click_count: 1,
                        first_mouse: false,
                    }),
                    app,
                );
                window.dispatch_event(
                    PlatformInput::MouseUp(MouseUpEvent {
                        button: MouseButton::Left,
                        position: local,
                        modifiers: Modifiers::default(),
                        click_count: 1,
                    }),
                    app,
                );
                json!({"ok": true})
            }
            "key" => {
                let key_name = match cmd.key.as_str() {
                    "return" => "enter",
                    "esc" => "escape",
                    "up" => "up",
                    "down" => "down",
                    other => other,
                };
                let mods = Modifiers {
                    control: cmd.ctrl,
                    shift: cmd.shift,
                    ..Modifiers::default()
                };
                let n = cmd.count.max(1);
                for _ in 0..n {
                    window.simulate_key_press(key_name, mods, app);
                }
                json!({"ok": true})
            }
            "text" => {
                // 含回车/换行拆段：换行符走 enter 键，其余文本走 input handler 上屏。
                let mut rest = cmd.text.as_str();
                while !rest.is_empty() {
                    if let Some(pos) = rest.find(['\r', '\n']) {
                        let head = &rest[..pos];
                        if !head.is_empty() {
                            window.simulate_text_input(head, app);
                        }
                        let after = &rest[pos + 1..];
                        rest = if rest[pos..].starts_with("\r\n") {
                            &rest[pos + 2..]
                        } else {
                            after
                        };
                        window.simulate_key_press("enter", Modifiers::default(), app);
                    } else {
                        window.simulate_text_input(rest, app);
                        break;
                    }
                }
                json!({"ok": true})
            }
            _ => json!({"ok": false, "err": format!("unknown op {}", cmd.op)}),
        }
    });
    match res {
        Ok(v) => v,
        Err(e) => json!({"ok": false, "err": e.to_string()}),
    }
}

/// 启动自动化桥并在 `data_dir/automation-port.txt` 写入监听端口。
pub fn start(data_dir: &Path, win_handle: AnyWindowHandle, cx: &mut App) {
    if std::env::var("RUS_TERM_AUTOMATION").as_deref() != Ok("1") {
        return;
    }
    gpui_kit::set_windows_system_pointer_ignored(true);

    let listener = match TcpListener::bind("127.0.0.1:0") {
        Ok(l) => l,
        Err(e) => {
            tracing::error!("automation bridge bind failed: {e}");
            return;
        }
    };
    let Ok(port) = listener.local_addr().map(|a| a.port()) else {
        return;
    };
    let _ = std::fs::write(data_dir.join("automation-port.txt"), port.to_string());

    let (tx, mut rx) =
        tokio::sync::mpsc::unbounded_channel::<(Command, std::sync::mpsc::Sender<Value>)>();

    std::thread::Builder::new()
        .name("automation-bridge".into())
        .spawn(move || {
            for incoming in listener.incoming() {
                let Ok(stream) = incoming else { continue };
                let tx_c = tx.clone();
                std::thread::spawn(move || handle_conn(stream, tx_c));
            }
        })
        .ok();

    cx.spawn(async move |cx: &mut gpui_kit::AsyncApp| {
        while let Some((cmd, reply_tx)) = rx.recv().await {
            let out: Value = cx.update(|app| run_command_on_window(&cmd, win_handle, app));
            let _ = reply_tx.send(out);
        }
    })
    .detach();
}

fn handle_conn(
    stream: TcpStream,
    tx: tokio::sync::mpsc::UnboundedSender<(Command, std::sync::mpsc::Sender<Value>)>,
) {
    let Ok(clone) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(clone);
    let mut writer = stream;
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if line.trim().is_empty() {
            continue;
        }
        let Ok(cmd) = serde_json::from_str::<Command>(&line) else {
            reply_line(&mut writer, json!({"ok": false, "err": "bad json"}));
            continue;
        };
        let (rtx, rrx) = std::sync::mpsc::channel();
        if tx.send((cmd, rtx)).is_err() {
            break;
        }
        let reply = rrx
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap_or_else(|_| json!({"ok": false, "err": "timeout"}));
        reply_line(&mut writer, reply);
    }
}
