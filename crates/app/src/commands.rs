//! Lệnh người dùng gửi từ UI và cách thực hiện chúng trên máy chủ âm thanh.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use switch_sound_core::{app_key, routing, AudioBackend, Backend, Config, Stream};

pub type SharedConfig = Arc<Mutex<Config>>;

/// macOS: âm lượng từng ứng dụng do Switch Sound tự làm (hệ số của process tap) nên mất khi ứng dụng phát lại hoặc
/// Switch Sound khởi động lại: phải tự nhớ. Linux / Windows: máy chủ âm thanh đã nhớ, không đụng tới.
const REMEMBER_LEVELS: bool = cfg!(target_os = "macos");

/// Ghi mức người dùng vừa đặt cho ứng dụng vào cấu hình.
fn remember_level(config: &SharedConfig, s: &Stream, percent: u32, muted: bool) {
    if !REMEMBER_LEVELS {
        return;
    }
    let mut cfg = config.lock().unwrap();
    if cfg.set_app_level(&app_key(s), percent, muted) {
        save(&cfg);
    }
}

/// Áp lại mức đã nhớ cho các ứng dụng đang ở mức mặc định (vừa bắt đầu phát, hoặc Switch Sound vừa mở).
/// Người dùng kéo về 100% thì mức đã nhớ bị xoá ngay trong lệnh đó, nên ở đây không áp lại nhầm.
pub fn restore_levels(be: &mut Backend, config: &SharedConfig) -> switch_sound_core::Result<()> {
    if !REMEMBER_LEVELS {
        return Ok(());
    }
    let levels = config.lock().unwrap().app_levels.clone();
    if levels.is_empty() {
        return Ok(());
    }
    for s in be.streams()?.iter().filter(|s| s.volume_percent == 100 && !s.muted) {
        let Some(level) = levels.get(&app_key(s)) else { continue };
        if level.percent != 100 {
            be.set_stream_volume(s, level.percent)?;
        }
        if level.muted {
            be.set_stream_mute(s.index, true)?;
        }
    }
    Ok(())
}

pub enum Cmd {
    Select { stream: u32, device: String, multi: bool },
    StreamVolume { stream: u32, percent: u32 },
    StreamMute { stream: u32 },
    TogglePin { app: String, stream: u32 },
    ToggleFallback,
    SetDefault { device: String },
    DeviceVolume { device: String, percent: u32 },
    DeviceMute { device: String },
    RemoveRule { app: String },
    // Điều khiển chung cho cả nhóm luồng của một ứng dụng
    SelectGroup { app: String, device: String, multi: bool },
    GroupVolume { app: String, percent: u32 },
    GroupMute { app: String },
    /// MPRIS đổi (tab / bài mới): ghép lại luồng với tab, áp thiết bị đã nhớ.
    MediaSync,
    /// Chỉ vẽ lại giao diện (VD: vừa đổi ngôn ngữ).
    Refresh,
    /// Bỏ nhớ thiết bị cho tab của luồng.
    ForgetTab { stream: u32 },
}

/// Gom lệnh dồn dập (kéo thanh âm lượng): mỗi đối tượng chỉ giữ lệnh âm lượng cuối.
pub fn coalesce(batch: Vec<Cmd>) -> Vec<Cmd> {
    let mut last_app_vol: HashMap<u32, usize> = HashMap::new();
    let mut last_dev_vol: HashMap<String, usize> = HashMap::new();
    for (i, c) in batch.iter().enumerate() {
        match c {
            Cmd::StreamVolume { stream, .. } => {
                last_app_vol.insert(*stream, i);
            }
            Cmd::DeviceVolume { device, .. } => {
                last_dev_vol.insert(device.clone(), i);
            }
            Cmd::GroupVolume { app, .. } => {
                last_dev_vol.insert(format!("app:{app}"), i);
            }
            _ => {}
        }
    }
    batch
        .into_iter()
        .enumerate()
        .filter(|(i, c)| match c {
            Cmd::StreamVolume { stream, .. } => last_app_vol.get(stream) == Some(i),
            Cmd::DeviceVolume { device, .. } => last_dev_vol.get(device) == Some(i),
            Cmd::GroupVolume { app, .. } => last_dev_vol.get(&format!("app:{app}")) == Some(i),
            _ => true,
        })
        .map(|(_, c)| c)
        .collect()
}

/// Bật / tắt `device` trong danh sách đích (chế độ nhiều thiết bị) hoặc thay hẳn.
fn pick_targets(mut targets: Vec<String>, device: String, multi: bool) -> Vec<String> {
    if !multi {
        return vec![device];
    }
    if let Some(pos) = targets.iter().position(|t| *t == device) {
        if targets.len() > 1 {
            targets.remove(pos);
        }
    } else {
        targets.push(device);
    }
    targets
}

pub fn run_cmd(be: &mut Backend, config: &SharedConfig, cmd: Cmd) -> switch_sound_core::Result<()> {
    match cmd {
        Cmd::Select { stream, device, multi } => {
            if std::env::var_os("SWITCH_SOUND_DEBUG").is_some() {
                eprintln!("cmd select stream={stream} device={device} multi={multi}");
            }
            let devices = be.devices()?;
            let streams = be.streams()?;
            let Some(st) = streams.iter().find(|s| s.index == stream) else { return Ok(()) };

            let targets = pick_targets(routing::current_targets(st, &devices), device, multi);
            routing::apply(be, &[st], &targets)?;
            routing::cleanup_combos(be)?;
            crate::media::remember(st.index, &targets);

            // App đã ghim: cập nhật quy tắc theo lựa chọn mới.
            let app = app_key(st);
            let mut cfg = config.lock().unwrap();
            if cfg.rule_for(&app).is_some() {
                cfg.set_rule(&app, targets);
                save(&cfg);
            }
        }
        Cmd::StreamVolume { stream, percent } => {
            if let Some(s) = be.streams()?.iter().find(|s| s.index == stream) {
                // Nhớ TRƯỚC khi đặt: luồng watcher không kịp áp lại mức cũ giữa hai bước.
                remember_level(config, s, percent, s.muted);
                be.set_stream_volume(s, percent)?;
            }
        }
        Cmd::StreamMute { stream } => {
            if let Some(s) = be.streams()?.iter().find(|s| s.index == stream) {
                remember_level(config, s, s.volume_percent, !s.muted);
                be.set_stream_mute(s.index, !s.muted)?;
            }
        }
        Cmd::TogglePin { app, stream } => {
            let devices = be.devices()?;
            let streams = be.streams()?;
            let mut cfg = config.lock().unwrap();
            if cfg.rule_for(&app).is_some() {
                cfg.remove_rule(&app);
            } else if let Some(s) = streams.iter().find(|s| s.index == stream) {
                let targets = routing::current_targets(s, &devices);
                if !targets.is_empty() {
                    cfg.set_rule(&app, targets);
                }
            }
            save(&cfg);
        }
        Cmd::ToggleFallback => {
            let mut cfg = config.lock().unwrap();
            cfg.fallback_to_speaker = !cfg.fallback_to_speaker;
            save(&cfg);
        }
        Cmd::SetDefault { device } => be.set_default_device(&device)?,
        Cmd::DeviceVolume { device, percent } => {
            if let Some(d) = be.devices()?.into_iter().find(|d| d.name == device) {
                be.set_device_volume(&d, percent)?;
            }
        }
        Cmd::DeviceMute { device } => {
            if let Some(d) = be.devices()?.into_iter().find(|d| d.name == device) {
                be.set_device_mute(d.index, !d.muted)?;
            }
        }
        Cmd::RemoveRule { app } => {
            let mut cfg = config.lock().unwrap();
            cfg.remove_rule(&app);
            save(&cfg);
        }
        Cmd::SelectGroup { app, device, multi } => {
            let devices = be.devices()?;
            let streams = be.streams()?;
            let group: Vec<&Stream> = streams.iter().filter(|s| app_key(s) == app).collect();
            let Some(first) = group.first() else { return Ok(()) };
            let targets = pick_targets(routing::current_targets(first, &devices), device, multi);
            routing::apply(be, &group, &targets)?;
            routing::cleanup_combos(be)?;
            for s in &group {
                crate::media::remember(s.index, &targets);
            }
            let mut cfg = config.lock().unwrap();
            if cfg.rule_for(&app).is_some() {
                cfg.set_rule(&app, targets);
                save(&cfg);
            }
        }
        Cmd::GroupVolume { app, percent } => {
            for s in be.streams()?.iter().filter(|s| app_key(s) == app) {
                remember_level(config, s, percent, s.muted);
                be.set_stream_volume(s, percent)?;
            }
        }
        Cmd::GroupMute { app } => {
            let streams: Vec<Stream> = be.streams()?.into_iter().filter(|s| app_key(s) == app).collect();
            let mute = !streams.iter().all(|s| s.muted);
            for s in &streams {
                remember_level(config, s, s.volume_percent, mute);
                be.set_stream_mute(s.index, mute)?;
            }
        }
        Cmd::MediaSync => crate::media::sync(be)?,
        Cmd::Refresh => {}
        Cmd::ForgetTab { stream } => crate::media::forget(stream),
    }
    Ok(())
}

pub fn save(cfg: &Config) {
    if let Err(e) = cfg.save() {
        eprintln!("không lưu được cấu hình: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vol(c: &Cmd) -> Option<u32> {
        match c {
            Cmd::StreamVolume { percent, .. } | Cmd::DeviceVolume { percent, .. } | Cmd::GroupVolume { percent, .. } => {
                Some(*percent)
            }
            _ => None,
        }
    }

    #[test]
    fn coalesce_keeps_last_volume_per_target() {
        let out = coalesce(vec![
            Cmd::StreamVolume { stream: 1, percent: 10 },
            Cmd::StreamVolume { stream: 2, percent: 20 },
            Cmd::StreamMute { stream: 1 },
            Cmd::StreamVolume { stream: 1, percent: 30 },
            Cmd::GroupVolume { app: "a".into(), percent: 40 },
            Cmd::GroupVolume { app: "a".into(), percent: 50 },
        ]);
        let vols: Vec<Option<u32>> = out.iter().map(vol).collect();
        assert_eq!(vols, vec![Some(20), None, Some(30), Some(50)]);
    }

    #[test]
    fn pick_targets_toggles_in_multi_mode() {
        let t = vec!["a".to_string(), "b".to_string()];
        assert_eq!(pick_targets(t.clone(), "c".into(), false), vec!["c"]);
        assert_eq!(pick_targets(t.clone(), "c".into(), true), vec!["a", "b", "c"]);
        assert_eq!(pick_targets(t, "a".into(), true), vec!["b"]);
        // Không bỏ thiết bị cuối cùng.
        assert_eq!(pick_targets(vec!["a".into()], "a".into(), true), vec!["a"]);
    }
}
