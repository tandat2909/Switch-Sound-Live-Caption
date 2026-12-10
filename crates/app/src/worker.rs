//! Luồng nền: watcher (sự kiện PipeWire + tự áp quy tắc) và worker (thực hiện lệnh từ UI).

use std::sync::mpsc::Receiver;
use std::time::Duration;

use slint::Weak;
use switch_sound_core::{engine, AudioBackend, Backend, Watcher};

use crate::commands::{coalesce, restore_levels, run_cmd, Cmd, SharedConfig};
use crate::view_model::{apply_snapshot, Snapshot};
use crate::AppWindow;

const CLIENT: &str = "switch-sound-gui";

pub fn spawn_watcher(ui: Weak<AppWindow>, config: SharedConfig) {
    std::thread::spawn(move || loop {
        if let Err(e) = watch_loop(&ui, &config) {
            set_status(&ui, false, switch_sound_core::t!("Mất kết nối: {}", e));
        }
        // Máy chủ âm thanh khởi động lại / mất kết nối: thử lại.
        std::thread::sleep(Duration::from_secs(2));
    });
}

fn watch_loop(ui: &Weak<AppWindow>, config: &SharedConfig) -> switch_sound_core::Result<()> {
    let mut be = Backend::connect(CLIENT)?;
    {
        let cfg = config.lock().unwrap().clone();
        engine::apply_all(&mut be, &cfg)?;
    }
    let mut watcher = Watcher::new(&mut be)?;
    // Ẩn trên giao diện những tính năng nền tảng không có.
    let caps = be.capabilities();
    let _ = ui.upgrade_in_event_loop(move |ui| crate::view_model::apply_caps(&ui, caps));
    if let Err(e) = restore_levels(&mut be, config) {
        eprintln!("âm lượng đã nhớ: {e}");
    }
    push(ui, &mut be, config)?;
    loop {
        let events = watcher.next(&mut be)?;
        if events.is_empty() {
            continue;
        }
        let cfg = config.lock().unwrap().clone();
        if let Err(e) = engine::handle(&mut be, &cfg, &events) {
            eprintln!("áp quy tắc: {e}");
        }
        // Luồng mới của một tab trình duyệt: áp thiết bị đã nhớ cho tab (ưu tiên hơn quy tắc app).
        if let Err(e) = crate::media::sync(&mut be) {
            eprintln!("media: {e}");
        }
        if let Err(e) = restore_levels(&mut be, config) {
            eprintln!("âm lượng đã nhớ: {e}");
        }
        push(ui, &mut be, config)?;
    }
}

pub fn spawn_worker(ui: Weak<AppWindow>, config: SharedConfig, rx: Receiver<Cmd>) {
    std::thread::spawn(move || {
        let mut be: Option<Backend> = None;
        while let Ok(first) = rx.recv() {
            // Gom lệnh dồn dập (kéo thanh âm lượng): chỉ giữ giá trị cuối.
            let mut batch = vec![first];
            while let Ok(c) = rx.try_recv() {
                batch.push(c);
            }
            let batch = coalesce(batch);

            if be.is_none() {
                be = Backend::connect(CLIENT).ok();
            }
            let Some(b) = be.as_mut() else { continue };
            for cmd in batch {
                if let Err(e) = run_cmd(b, &config, cmd) {
                    eprintln!("lệnh lỗi: {e}");
                }
            }
            if push(&ui, b, &config).is_err() {
                be = None; // kết nối hỏng, lần sau kết nối lại
            }
        }
    });
}

/// Đọc trạng thái hiện tại và đẩy lên luồng UI.
fn push(ui: &Weak<AppWindow>, be: &mut Backend, config: &SharedConfig) -> switch_sound_core::Result<()> {
    let snap = Snapshot {
        devices: be.devices()?,
        streams: be.streams()?,
        config: config.lock().unwrap().clone(),
        fixed_volume: be.fixed_volume_devices().unwrap_or_default(),
    };
    let _ = ui.upgrade_in_event_loop(move |ui| apply_snapshot(&ui, snap));
    Ok(())
}

fn set_status(ui: &Weak<AppWindow>, connected: bool, text: String) {
    let _ = ui.upgrade_in_event_loop(move |ui| {
        ui.set_connected(connected);
        ui.set_status(text.into());
    });
}
