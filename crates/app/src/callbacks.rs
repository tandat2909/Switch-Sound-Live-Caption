//! Nối các callback của cửa sổ chính: phần lớn chỉ gửi lệnh sang worker.

use std::sync::mpsc::Sender;

use slint::ComponentHandle;
use switch_sound_core::t;

use crate::captions;
use crate::commands::{Cmd, SharedConfig};
use crate::view_model;
use crate::AppWindow;

pub fn wire(ui: &AppWindow, tx: Sender<Cmd>, config: SharedConfig) {
    // Luồng
    let t = tx.clone();
    ui.on_select_device(move |stream, device, multi| {
        let _ = t.send(Cmd::Select { stream: stream as u32, device: device.into(), multi });
    });
    let t = tx.clone();
    ui.on_set_stream_volume(move |stream, v| {
        let _ = t.send(Cmd::StreamVolume { stream: stream as u32, percent: v.max(0) as u32 });
    });
    let t = tx.clone();
    ui.on_toggle_stream_mute(move |stream| {
        let _ = t.send(Cmd::StreamMute { stream: stream as u32 });
    });
    let t = tx.clone();
    ui.on_forget_tab(move |stream| {
        let _ = t.send(Cmd::ForgetTab { stream: stream as u32 });
    });
    let t = tx.clone();
    ui.on_toggle_pin(move |app, stream| {
        let _ = t.send(Cmd::TogglePin { app: app.into(), stream: stream as u32 });
    });

    // Nhóm luồng của một ứng dụng
    let t = tx.clone();
    ui.on_select_group(move |app, device, multi| {
        let _ = t.send(Cmd::SelectGroup { app: app.into(), device: device.into(), multi });
    });
    let t = tx.clone();
    ui.on_set_group_volume(move |app, v| {
        let _ = t.send(Cmd::GroupVolume { app: app.into(), percent: v.max(0) as u32 });
    });
    let t = tx.clone();
    ui.on_toggle_group_mute(move |app| {
        let _ = t.send(Cmd::GroupMute { app: app.into() });
    });
    let w = ui.as_weak();
    ui.on_toggle_group(move |key| {
        if let Some(ui) = w.upgrade() {
            view_model::toggle_group(&ui, &key);
        }
    });

    // Thiết bị và quy tắc
    let t = tx.clone();
    ui.on_toggle_fallback(move || {
        let _ = t.send(Cmd::ToggleFallback);
    });
    let t = tx.clone();
    ui.on_set_default(move |device| {
        let _ = t.send(Cmd::SetDefault { device: device.into() });
    });
    let t = tx.clone();
    ui.on_set_device_volume(move |device, v| {
        let _ = t.send(Cmd::DeviceVolume { device: device.into(), percent: v.max(0) as u32 });
    });
    let t = tx.clone();
    ui.on_toggle_device_mute(move |device| {
        let _ = t.send(Cmd::DeviceMute { device: device.into() });
    });
    let t = tx.clone();
    ui.on_remove_rule(move |app| {
        let _ = t.send(Cmd::RemoveRule { app: app.into() });
    });

    // Thu nhỏ / mở rộng thanh bên (nhớ lại cho lần mở sau).
    let (w, c) = (ui.as_weak(), config.clone());
    ui.on_toggle_sidebar(move || {
        let Some(ui) = w.upgrade() else { return };
        let v = !ui.get_sidebar_collapsed();
        ui.set_sidebar_collapsed(v);
        let mut cfg = c.lock().unwrap();
        cfg.sidebar_collapsed = v;
        if let Err(e) = cfg.save() {
            eprintln!("không lưu được cấu hình: {e}");
        }
    });

    // Nút "Thoát ứng dụng" ở thanh bên: thoát hẳn (đóng cửa sổ chỉ ẩn xuống khay).
    ui.on_quit_app(|| {
        let _ = slint::quit_event_loop();
    });

    // Khởi động cùng hệ thống
    let w = ui.as_weak();
    ui.on_toggle_autostart(move || {
        let Some(ui) = w.upgrade() else { return };
        let want = !crate::autostart::is_enabled();
        let err = match crate::autostart::set_enabled(want) {
            Ok(()) => String::new(),
            Err(e) => {
                eprintln!("không đổi được khởi động cùng hệ thống: {e}");
                t!("Không đổi được: {}", e)
            }
        };
        ui.set_autostart(crate::autostart::is_enabled());
        ui.set_autostart_error(err.into());
    });

    // Ngôn ngữ giao diện
    let (w, c, t) = (ui.as_weak(), config.clone(), tx.clone());
    ui.on_set_language(move |lang| {
        {
            let mut cfg = c.lock().unwrap();
            cfg.language = Some(lang.to_string());
            if let Err(e) = cfg.save() {
                eprintln!("không lưu được cấu hình: {e}");
            }
        }
        crate::i18n::apply(&lang);
        if let Some(ui) = w.upgrade() {
            // Chữ do Rust tạo (trạng thái nhà cung cấp AI…) dựng lại theo ngôn ngữ mới.
            crate::ai_page::refresh(&ui, &c);
            ui.set_language(lang);
        }
        // Vẽ lại các chuỗi tạo trong Rust (trạng thái, dòng phụ…) theo ngôn ngữ mới.
        let _ = t.send(Cmd::Refresh);
    });

    // Phụ đề
    let w = ui.as_weak();
    ui.on_open_caption(move |stream| {
        if let Some(ui) = w.upgrade() {
            captions::open_for(&ui.get_apps(), stream, &config);
        }
    });
}
