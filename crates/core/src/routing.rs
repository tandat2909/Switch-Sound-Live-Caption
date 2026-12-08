//! Định tuyến luồng tới một hoặc nhiều thiết bị.
//! Nhiều thiết bị = một sink gộp (module-combine-sink) chỉ gồm đúng các thiết bị được chọn.

use crate::backend::{AudioBackend, Backend};
use crate::error::Result;
use crate::model::{Device, Stream};

pub const COMBO_PREFIX: &str = "switch_sound_combo_";

/// Tên sink gộp ổn định cho một tập thiết bị (không phụ thuộc thứ tự).
pub fn combo_name(members: &[String]) -> String {
    let mut m: Vec<&str> = members.iter().map(String::as_str).collect();
    m.sort_unstable();
    // FNV-1a 64-bit
    let mut h: u64 = 0xcbf29ce484222325;
    for b in m.join(",").bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{COMBO_PREFIX}{h:016x}")
}

/// Đọc danh sách `slaves=a,b` từ tham số module.
pub fn parse_slaves(args: &str) -> Vec<String> {
    args.split_whitespace()
        .find_map(|kv| kv.strip_prefix("slaves="))
        .map(|v| v.trim_matches(|c| c == '"' || c == '\'').split(',').map(str::to_string).collect())
        .unwrap_or_default()
}

/// Các thiết bị thật mà luồng đang phát ra (mở rộng sink gộp thành thành viên).
pub fn current_targets(stream: &Stream, devices: &[Device]) -> Vec<String> {
    match devices.iter().find(|d| d.index == stream.device_index) {
        Some(d) if d.is_combo() => d.combo_members.clone(),
        Some(d) => vec![d.name.clone()],
        None => vec![],
    }
}

fn same_set(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && a.iter().all(|x| b.contains(x))
}

/// Tìm hoặc tạo sink gộp cho tập thiết bị, trả về index của sink.
pub fn ensure_combo(be: &mut Backend, members: &[&Device]) -> Result<u32> {
    let names: Vec<String> = members.iter().map(|d| d.name.clone()).collect();
    let sink = combo_name(&names);
    if let Some(d) = be.devices()?.into_iter().find(|d| d.name == sink) {
        return Ok(d.index);
    }
    let desc = format!(
        "Switch Sound: {}",
        members.iter().map(|d| d.short_label()).collect::<Vec<_>>().join(" + ")
    )
    .replace(['"', '\''], "");
    let args = format!(
        "sink_name={sink} slaves={} sink_properties='device.description=\"{desc}\"'",
        names.join(",")
    );
    be.load_module("module-combine-sink", &args)?;
    be.devices()?
        .into_iter()
        .find(|d| d.name == sink)
        .map(|d| d.index)
        .ok_or_else(|| crate::Error::Failed(crate::t!("tạo sink gộp")))
}

/// Đưa các luồng tới tập thiết bị `targets` (tên sink).
/// Thiết bị không còn kết nối bị bỏ qua; không còn thiết bị nào thì không làm gì.
/// Trả về `true` nếu có thay đổi.
pub fn apply(be: &mut Backend, streams: &[&Stream], targets: &[String]) -> Result<bool> {
    let devices = be.devices()?;
    let present: Vec<&Device> = targets
        .iter()
        .filter_map(|t| devices.iter().find(|d| &d.name == t && !d.is_combo()))
        .collect();
    let present_names: Vec<String> = present.iter().map(|d| d.name.clone()).collect();

    let sink = match present.as_slice() {
        [] => return Ok(false),
        [one] => one.index,
        many => ensure_combo(be, many)?,
    };

    let mut changed = false;
    for s in streams {
        if same_set(&current_targets(s, &devices), &present_names) && s.device_index == sink {
            continue;
        }
        be.move_stream(s.index, sink)?;
        changed = true;
    }
    Ok(changed)
}

/// Gỡ các sink gộp không còn luồng nào dùng.
pub fn cleanup_combos(be: &mut Backend) -> Result<()> {
    let devices = be.devices()?;
    let streams = be.streams()?;
    for d in devices.iter().filter(|d| d.is_combo()) {
        let used = streams.iter().any(|s| s.device_index == d.index);
        if !used {
            if let Some(m) = d.owner_module {
                be.unload_module(m)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combo_name_is_order_independent() {
        let a = combo_name(&["x".into(), "y".into()]);
        let b = combo_name(&["y".into(), "x".into()]);
        assert_eq!(a, b);
        assert!(a.starts_with(COMBO_PREFIX));
        assert_ne!(a, combo_name(&["x".into(), "z".into()]));
    }

    #[test]
    fn parses_slaves_argument() {
        let args = "sink_name=s slaves=alsa_output.a,bluez_output.b sink_properties='device.description=\"A + B\"'";
        assert_eq!(parse_slaves(args), vec!["alsa_output.a", "bluez_output.b"]);
        assert!(parse_slaves("sink_name=s").is_empty());
    }
}
