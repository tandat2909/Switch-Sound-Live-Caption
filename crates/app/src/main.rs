//! Switch Sound – giao diện Slint.
//!
//! Luồng:
//! - UI (luồng chính): chỉ hiển thị và gửi lệnh qua channel.
//! - watcher: chờ sự kiện từ PipeWire, tự áp quy tắc, đẩy trạng thái mới lên UI.
//! - worker: thực hiện lệnh của người dùng (chuyển thiết bị, âm lượng, ghim...).
//!
//! Các module:
//! - `window_kind`: kiểu cửa sổ (thường / popup / phụ đề nổi).
//! - `commands`: lệnh từ UI và cách thực hiện.
//! - `worker`: luồng nền watcher + worker.
//! - `view_model`: dữ liệu lõi -> model Slint, nhóm luồng theo ứng dụng.
//! - `callbacks`: nối callback của cửa sổ chính.
//! - `tray`, `tray_popup`, `sni`: icon khay và popup chuyển nhanh (Linux: StatusNotifierItem;
//!   Windows: crate `tray-icon`; macOS: icon thanh menu qua `tray-icon`, `tray_macos.rs`).
//! - `captions`: cửa sổ phụ đề và phụ đề nổi.
//! - `media`: Media Session (MPRIS / SMTC trên Windows) — tên bài, ảnh bìa, nhớ thiết bị theo tab.
//! - `settings_page`: trang Cài đặt (bộ xử lý, lưu trữ, model AI).

// Windows (bản release): app giao diện, không mở cửa sổ console kèm theo.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use switch_sound_core::Config;

mod ai_keys;
mod ai_page;
mod autostart;
mod callbacks;
mod captions;
mod commands;
mod history_page;
mod i18n;
mod media;
mod rooms;
mod settings_page;
mod summary_window;
#[cfg(target_os = "linux")]
mod sni;
#[cfg(target_os = "linux")]
mod tray;
#[cfg(target_os = "macos")]
#[path = "tray_macos.rs"]
mod tray;
#[cfg(windows)]
#[path = "tray_win.rs"]
mod tray;
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
#[path = "tray_stub.rs"]
mod tray;
mod tray_popup;
mod view_model;
mod window_kind;
mod worker;

use commands::{Cmd, SharedConfig};

slint::include_modules!();

fn main() -> Result<(), slint::PlatformError> {
    window_kind::select_backend()?;

    let ui = AppWindow::new()?;
    view_model::init(&ui);

    let config: SharedConfig = Arc::new(Mutex::new(Config::load()));
    switch_sound_caption::models::migrate_old_layout();
    settings_page::setup(&ui, config.clone());
    ai_page::setup(&ui, config.clone());
    summary_window::init(config.clone());
    history_page::setup(&ui, config.clone());
    ui.set_fallback(config.lock().unwrap().fallback_to_speaker);
    ui.set_sidebar_collapsed(config.lock().unwrap().sidebar_collapsed);

    let (tx, rx) = mpsc::channel::<Cmd>();
    // Media Session (MPRIS): đổi tab / bài -> ghép lại luồng và áp thiết bị nhớ theo tab.
    let t = tx.clone();
    media::start(move || {
        let _ = t.send(Cmd::MediaSync);
    });
    callbacks::wire(&ui, tx.clone(), config.clone());
    tray_popup::setup(&ui, tx, config.clone())?;
    // Ngôn ngữ giao diện: phải chọn sau khi đã tạo cửa sổ Slint.
    let lang = i18n::setting(&config.lock().unwrap());
    i18n::apply(&lang);
    ui.set_language(lang.into());
    ui.set_autostart(autostart::is_enabled());
    tray::start(&ui);
    worker::spawn_watcher(ui.as_weak(), config.clone());
    worker::spawn_worker(ui.as_weak(), config, rx);

    // Đóng cửa sổ = ẩn xuống khay; thoát hẳn bằng menu "Thoát" trên icon khay.
    ui.window().on_close_requested(|| slint::CloseRequestResponse::HideWindow);
    // Kiểm thử: mở thẳng một trang (0 Ứng dụng, 1 Thiết bị, 2 Quy tắc, 3 Cài đặt, 4 Lịch sử).
    if let Some(p) = std::env::var("SWITCH_SOUND_PAGE").ok().and_then(|v| v.parse().ok()) {
        ui.set_page(p);
        if p == history_page::PAGE {
            history_page::refresh();
        }
    }
    if let Some(t) = std::env::var("SWITCH_SOUND_SETTINGS_TAB").ok().and_then(|v| v.parse().ok()) {
        ui.set_settings_tab(t);
    }
    if std::env::var_os("SWITCH_SOUND_ADD_DIALOG").is_some() {
        ui.set_add_open(true);
    }
    if !std::env::args().any(|a| a == "--hidden") {
        ui.show()?;
    }
    slint::run_event_loop_until_quit()
}
