//! Tìm thiết bị / luồng theo chuỗi người dùng nhập (số, bí danh, tên).

use crate::error::{Error, Result};
use crate::model::{Device, DeviceKind, Stream};

fn alias_kind(q: &str) -> Option<DeviceKind> {
    match q {
        "bt" | "bluetooth" | "blue" | "tainghe" | "tai-nghe" | "headphone" | "headset" => {
            Some(DeviceKind::Bluetooth)
        }
        "speaker" | "speakers" | "loa" | "local" | "analog" | "may" | "máy" | "jack" | "wired"
        | "day" | "dây" => {
            Some(DeviceKind::Speaker)
        }
        "hdmi" => Some(DeviceKind::Hdmi),
        "usb" => Some(DeviceKind::Usb),
        _ => None,
    }
}

/// Tìm thiết bị: số index, `default`, bí danh (`bt`, `loa`, `hdmi`, `usb`),
/// tên đầy đủ hoặc một phần mô tả.
pub fn find_device<'a>(devices: &'a [Device], query: &str) -> Result<&'a Device> {
    let q = query.trim().to_lowercase();

    if let Ok(idx) = q.parse::<u32>() {
        return devices
            .iter()
            .find(|d| d.index == idx)
            .ok_or_else(|| Error::DeviceNotFound(query.into()));
    }
    if q == "default" || q == "mặc-định" {
        return devices
            .iter()
            .find(|d| d.is_default)
            .ok_or_else(|| Error::DeviceNotFound(query.into()));
    }
    if let Some(d) = devices.iter().find(|d| d.name.to_lowercase() == q) {
        return Ok(d);
    }

    let matches: Vec<&Device> = match alias_kind(&q) {
        Some(kind) => devices.iter().filter(|d| d.kind == kind).collect(),
        None => devices
            .iter()
            .filter(|d| d.description.to_lowercase().contains(&q) || d.name.to_lowercase().contains(&q))
            .collect(),
    };

    match matches.as_slice() {
        [] => Err(Error::DeviceNotFound(query.into())),
        [one] => Ok(one),
        many => Err(Error::AmbiguousDevice {
            query: query.into(),
            candidates: many.iter().map(|d| format!("#{} {}", d.index, d.description)).collect(),
        }),
    }
}

/// Tìm luồng: số index, `all`, hoặc một phần tên ứng dụng / tên tiến trình.
/// Có thể trả về nhiều luồng (ví dụ nhiều tab Chrome cùng phát).
pub fn find_streams<'a>(streams: &'a [Stream], query: &str) -> Result<Vec<&'a Stream>> {
    let q = query.trim().to_lowercase();

    let found: Vec<&Stream> = if let Ok(idx) = q.parse::<u32>() {
        streams.iter().filter(|s| s.index == idx).collect()
    } else if q == "all" || q == "tất-cả" {
        streams.iter().collect()
    } else {
        streams
            .iter()
            .filter(|s| {
                s.app_name.to_lowercase().contains(&q)
                    || s.binary.as_deref().is_some_and(|b| b.to_lowercase().contains(&q))
            })
            .collect()
    };

    if found.is_empty() {
        Err(Error::StreamNotFound(query.into()))
    } else {
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(index: u32, name: &str, desc: &str, default: bool) -> Device {
        Device {
            index,
            name: name.into(),
            description: desc.into(),
            kind: DeviceKind::classify(name, None),
            is_default: default,
            running: false,
            volume_percent: 100,
            muted: false,
            channels: 2,
            monitor_source: String::new(),
            ports: vec![],
            active_port: None,
            owner_module: None,
            combo_members: vec![],
        }
    }

    fn stream(index: u32, app: &str, bin: &str) -> Stream {
        Stream {
            index,
            app_name: app.into(),
            binary: Some(bin.into()),
            pid: None,
            media_name: None,
            icon_name: None,
            device_index: 0,
            channels: 2,
            volume_percent: 100,
            muted: false,
            corked: false,
        }
    }

    fn devices() -> Vec<Device> {
        vec![
            dev(52, "alsa_output.pci-0000_00_1f.3.analog-stereo", "Built-in Audio Analog Stereo", false),
            dev(154, "bluez_output.50_1B_6A_64_AB_AA.1", "Tai nghe XYZ", true),
        ]
    }

    #[test]
    fn device_by_alias_index_and_text() {
        let d = devices();
        assert_eq!(find_device(&d, "bt").unwrap().index, 154);
        assert_eq!(find_device(&d, "loa").unwrap().index, 52);
        assert_eq!(find_device(&d, "52").unwrap().index, 52);
        assert_eq!(find_device(&d, "default").unwrap().index, 154);
        assert_eq!(find_device(&d, "built-in").unwrap().index, 52);
        assert!(find_device(&d, "hdmi").is_err());
    }

    #[test]
    fn ambiguous_device() {
        let mut d = devices();
        d.push(dev(200, "bluez_output.AA.1", "Loa BT", false));
        assert!(matches!(find_device(&d, "bt"), Err(Error::AmbiguousDevice { .. })));
    }

    #[test]
    fn streams_by_name_or_binary() {
        let s = vec![stream(1, "Google Chrome", "chrome"), stream(2, "Google Chrome", "chrome"), stream(3, "Spotify", "spotify")];
        assert_eq!(find_streams(&s, "chrome").unwrap().len(), 2);
        assert_eq!(find_streams(&s, "SPOT").unwrap()[0].index, 3);
        assert_eq!(find_streams(&s, "2").unwrap()[0].index, 2);
        assert_eq!(find_streams(&s, "all").unwrap().len(), 3);
        assert!(find_streams(&s, "vlc").is_err());
    }
}
