#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    rus_term_desktop::run()
}

#[cfg(not(windows))]
fn main() {}
