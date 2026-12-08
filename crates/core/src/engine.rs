//! Áp dụng quy tắc tự động khi có sự kiện.

use crate::backend::{AudioBackend, Backend};
use crate::config::{app_key, Config};
use crate::error::Result;
use crate::model::{DeviceKind, Stream};
use crate::routing;
use crate::watcher::Event;

/// Áp quy tắc cho mọi luồng đang có (khi khởi động).
pub fn apply_all(be: &mut Backend, cfg: &Config) -> Result<()> {
    let streams = be.streams()?;
    for s in &streams {
        if let Some(r) = cfg.rule_for(&app_key(s)) {
            routing::apply(be, &[s], &r.targets)?;
        }
    }
    routing::cleanup_combos(be)
}

/// Xử lý một loạt sự kiện từ [`crate::Watcher`].
pub fn handle(be: &mut Backend, cfg: &Config, events: &[Event]) -> Result<()> {
    let mut need_cleanup = false;

    for e in events {
        match e {
            // App mới phát: đưa về thiết bị theo quy tắc.
            Event::StreamAdded(s) => {
                if let Some(r) = cfg.rule_for(&app_key(s)) {
                    routing::apply(be, &[s], &r.targets)?;
                }
            }
            // Thiết bị quay lại (VD: Bluetooth kết nối lại): trả các app có quy tắc về.
            Event::DeviceAdded(d) if !d.is_combo() => {
                let streams = be.streams()?;
                reapply(be, cfg, &streams, |targets| targets.contains(&d.name))?;
                need_cleanup = true;
            }
            // Thiết bị mất: dồn về các thiết bị còn lại trong quy tắc, hoặc về loa máy.
            Event::DeviceRemoved(d) if !d.is_combo() => {
                let streams = be.streams()?;
                reapply(be, cfg, &streams, |targets| targets.contains(&d.name))?;
                if cfg.fallback_to_speaker && d.kind == DeviceKind::Bluetooth {
                    fallback_to_speaker(be, cfg, &d.name)?;
                }
                need_cleanup = true;
            }
            Event::StreamRemoved(_) | Event::StreamMoved { .. } => need_cleanup = true,
            _ => {}
        }
    }

    if need_cleanup {
        routing::cleanup_combos(be)?;
    }
    Ok(())
}

fn reapply(
    be: &mut Backend,
    cfg: &Config,
    streams: &[Stream],
    affected: impl Fn(&[String]) -> bool,
) -> Result<()> {
    for s in streams {
        if let Some(r) = cfg.rule_for(&app_key(s)) {
            if affected(&r.targets) {
                routing::apply(be, &[s], &r.targets)?;
            }
        }
    }
    Ok(())
}

/// Các app có quy tắc chỉ gồm thiết bị đã mất (không còn đích nào) -> loa máy.
fn fallback_to_speaker(be: &mut Backend, cfg: &Config, removed: &str) -> Result<()> {
    let devices = be.devices()?;
    let Some(speaker) = devices.iter().find(|d| d.kind == DeviceKind::Speaker) else {
        return Ok(());
    };
    for s in be.streams()? {
        let Some(r) = cfg.rule_for(&app_key(&s)) else { continue };
        let any_present = r
            .targets
            .iter()
            .any(|t| t != removed && devices.iter().any(|d| &d.name == t));
        if r.targets.iter().any(|t| t == removed) && !any_present && s.device_index != speaker.index {
            be.move_stream(s.index, speaker.index)?;
        }
    }
    Ok(())
}
