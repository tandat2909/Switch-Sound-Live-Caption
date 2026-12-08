//! So sánh trạng thái trước/sau mỗi lần máy chủ âm thanh báo thay đổi
//! và sinh ra các sự kiện có ý nghĩa với người dùng.

use crate::backend::{AudioBackend, Backend};
use crate::error::Result;
use crate::model::{Device, Stream};

#[derive(Debug, Clone)]
pub enum Event {
    DeviceAdded(Device),
    DeviceRemoved(Device),
    DefaultChanged(Device),
    HeadphonesPlugged(Device),
    HeadphonesUnplugged(Device),
    StreamAdded(Stream),
    StreamRemoved(Stream),
    StreamMoved { stream: Stream, from: u32 },
}

pub struct Watcher {
    devices: Vec<Device>,
    streams: Vec<Stream>,
}

impl Watcher {
    /// Đăng ký sự kiện và chụp trạng thái ban đầu.
    pub fn new(be: &mut Backend) -> Result<Self> {
        be.subscribe()?;
        Ok(Self { devices: be.devices()?, streams: be.streams()? })
    }

    pub fn devices(&self) -> &[Device] {
        &self.devices
    }

    pub fn streams(&self) -> &[Stream] {
        &self.streams
    }

    /// Chặn tới khi có thay đổi, rồi trả về danh sách sự kiện (có thể rỗng).
    pub fn next(&mut self, be: &mut Backend) -> Result<Vec<Event>> {
        be.wait_for_change()?;
        let devices = be.devices()?;
        let streams = be.streams()?;
        let events = diff(&self.devices, &devices, &self.streams, &streams);
        self.devices = devices;
        self.streams = streams;
        Ok(events)
    }
}

pub fn diff(
    old_d: &[Device],
    new_d: &[Device],
    old_s: &[Stream],
    new_s: &[Stream],
) -> Vec<Event> {
    let mut ev = Vec::new();

    for d in new_d {
        match old_d.iter().find(|o| o.index == d.index) {
            None => ev.push(Event::DeviceAdded(d.clone())),
            Some(o) => {
                match (o.headphones_plugged(), d.headphones_plugged()) {
                    (false, true) => ev.push(Event::HeadphonesPlugged(d.clone())),
                    (true, false) => ev.push(Event::HeadphonesUnplugged(d.clone())),
                    _ => {}
                }
                if d.is_default && !o.is_default {
                    ev.push(Event::DefaultChanged(d.clone()));
                }
            }
        }
    }
    for o in old_d {
        if !new_d.iter().any(|d| d.index == o.index) {
            ev.push(Event::DeviceRemoved(o.clone()));
        }
    }

    for s in new_s {
        match old_s.iter().find(|o| o.index == s.index) {
            None => ev.push(Event::StreamAdded(s.clone())),
            Some(o) if o.device_index != s.device_index => {
                ev.push(Event::StreamMoved { stream: s.clone(), from: o.device_index })
            }
            _ => {}
        }
    }
    for o in old_s {
        if !new_s.iter().any(|s| s.index == o.index) {
            ev.push(Event::StreamRemoved(o.clone()));
        }
    }
    ev
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{DeviceKind, Port, PortKind};

    fn analog(plugged: bool) -> Device {
        Device {
            index: 52,
            name: "alsa_output.pci".into(),
            description: "Built-in".into(),
            kind: DeviceKind::Speaker,
            is_default: false,
            running: false,
            volume_percent: 70,
            muted: false,
            ports: vec![
                Port { name: "analog-output-speaker".into(), description: "Speakers".into(), kind: PortKind::Speaker, plugged: None },
                Port { name: "analog-output-headphones".into(), description: "Headphones".into(), kind: PortKind::Headphones, plugged: Some(plugged) },
            ],
            channels: 2,
            monitor_source: String::new(),
            owner_module: None,
            combo_members: vec![],
            active_port: Some(if plugged { "analog-output-headphones" } else { "analog-output-speaker" }.into()),
        }
    }

    #[test]
    fn detects_jack_plug_and_unplug() {
        let ev = diff(&[analog(false)], &[analog(true)], &[], &[]);
        assert!(matches!(ev.as_slice(), [Event::HeadphonesPlugged(_)]));
        assert_eq!(analog(true).output_label(), "Tai nghe dây");
        let ev = diff(&[analog(true)], &[analog(false)], &[], &[]);
        assert!(matches!(ev.as_slice(), [Event::HeadphonesUnplugged(_)]));
    }

    #[test]
    fn detects_device_removed() {
        let ev = diff(&[analog(false)], &[], &[], &[]);
        assert!(matches!(ev.as_slice(), [Event::DeviceRemoved(_)]));
    }
}
