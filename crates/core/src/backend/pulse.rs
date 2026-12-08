//! Backend Linux: giao thức PulseAudio (PulseAudio hoặc PipeWire qua pipewire-pulse).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use libpulse_binding as pulse;
use pulse::callbacks::ListResult;
use pulse::context::introspect::{SinkInfo, SinkInputInfo, SinkPortInfo};
use pulse::context::subscribe::InterestMaskSet;
use pulse::context::{Context, FlagSet as ContextFlags, State as ContextState};
use pulse::def::{PortAvailable, SinkState};
use pulse::mainloop::standard::{IterateResult, Mainloop};
use pulse::operation::{Operation, State as OpState};
use pulse::proplist::{properties, Proplist};
use pulse::volume::{ChannelVolumes, Volume};

use super::{AudioBackend, Caps, MAX_VOLUME_PERCENT};
use crate::error::{Error, Result};
use crate::model::{Device, DeviceKind, Port, PortKind, Stream};

/// Kết nối đồng bộ tới máy chủ âm thanh (PulseAudio hoặc pipewire-pulse).
pub struct PulseBackend {
    // Thứ tự khai báo quyết định thứ tự drop: context phải huỷ trước mainloop.
    context: Context,
    mainloop: Mainloop,
    /// Bật khi máy chủ âm thanh báo có thay đổi (sau `subscribe`).
    dirty: Rc<Cell<bool>>,
}

impl PulseBackend {
    fn wait<T: ?Sized>(&mut self, op: Operation<T>) -> Result<()> {
        loop {
            match op.get_state() {
                OpState::Done => return Ok(()),
                OpState::Cancelled => return Err(Error::Cancelled),
                OpState::Running => iterate(&mut self.mainloop, true)?,
            }
        }
    }
}

impl AudioBackend for PulseBackend {
    fn connect(client_name: &str) -> Result<Self> {
        let mut proplist = Proplist::new().ok_or_else(|| Error::Connect("proplist".into()))?;
        proplist
            .set_str(properties::APPLICATION_NAME, client_name)
            .map_err(|_| Error::Connect("proplist".into()))?;

        let mainloop = Mainloop::new().ok_or_else(|| Error::Connect("mainloop".into()))?;
        let mut context = Context::new_with_proplist(&mainloop, client_name, &proplist)
            .ok_or_else(|| Error::Connect("context".into()))?;
        context
            .connect(None, ContextFlags::NOFLAGS, None)
            .map_err(|e| Error::Connect(e.to_string().unwrap_or_default()))?;

        // `Self` tạo ngay để `Drop` luôn ngắt kết nối, kể cả khi bắt tay lỗi giữa chừng.
        let mut be = Self { context, mainloop, dirty: Rc::new(Cell::new(false)) };
        loop {
            iterate(&mut be.mainloop, true)?;
            match be.context.get_state() {
                ContextState::Ready => break,
                ContextState::Failed | ContextState::Terminated => {
                    return Err(Error::Connect(
                        be.context.errno().to_string().unwrap_or_else(|| crate::t!("không rõ")),
                    ));
                }
                _ => {}
            }
        }
        Ok(be)
    }

    fn capabilities(&self) -> Caps {
        Caps::ALL
    }

    fn default_device_name(&mut self) -> Result<Option<String>> {
        let out = Rc::new(RefCell::new(None));
        let o = out.clone();
        let op = self.context.introspect().get_server_info(move |info| {
            *o.borrow_mut() = info.default_sink_name.as_ref().map(|s| s.to_string());
        });
        self.wait(op)?;
        let v = out.borrow_mut().take();
        Ok(v)
    }

    fn devices(&mut self) -> Result<Vec<Device>> {
        let default = self.default_device_name()?;
        let out = Rc::new(RefCell::new(Vec::new()));
        let failed = Rc::new(Cell::new(false));
        let (o, f) = (out.clone(), failed.clone());
        let op = self.context.introspect().get_sink_info_list(move |r| match r {
            ListResult::Item(info) => o.borrow_mut().push(device_from(info, default.as_deref())),
            ListResult::Error => f.set(true),
            ListResult::End => {}
        });
        self.wait(op)?;
        if failed.get() {
            return Err(Error::Pulse(crate::t!("không đọc được danh sách thiết bị")));
        }
        let mut v = std::mem::take(&mut *out.borrow_mut());
        v.sort_by_key(|d| d.index);
        if v.iter().any(|d| d.is_combo()) {
            let modules = self.modules()?;
            for d in v.iter_mut().filter(|d| d.is_combo()) {
                if let Some((_, args)) = modules.iter().find(|(i, _)| Some(*i) == d.owner_module) {
                    d.combo_members = crate::routing::parse_slaves(args);
                }
            }
        }
        Ok(v)
    }

    fn streams(&mut self) -> Result<Vec<Stream>> {
        let out = Rc::new(RefCell::new(Vec::new()));
        let failed = Rc::new(Cell::new(false));
        let (o, f) = (out.clone(), failed.clone());
        let op = self.context.introspect().get_sink_input_info_list(move |r| match r {
            // Luồng vừa mở chưa được gán thiết bị (INVALID_INDEX): bỏ qua,
            // nó sẽ xuất hiện ở lần đọc sau khi đã được nối vào một sink.
            // Luồng do module tạo (VD: đầu ra nội bộ của sink gộp, loopback) không phải ứng dụng.
            ListResult::Item(info)
                if info.sink != pulse::def::INVALID_INDEX && info.owner_module.is_none() =>
            {
                o.borrow_mut().push(stream_from(info))
            }
            ListResult::Item(_) => {}
            ListResult::Error => f.set(true),
            ListResult::End => {}
        });
        self.wait(op)?;
        if failed.get() {
            return Err(Error::Pulse(crate::t!("không đọc được danh sách luồng")));
        }
        let mut v = std::mem::take(&mut *out.borrow_mut());
        v.sort_by_key(|s| s.index);
        Ok(v)
    }

    /// Chuyển một luồng sang thiết bị phát khác.
    fn move_stream(&mut self, stream: u32, device: u32) -> Result<()> {
        let ok = Rc::new(Cell::new(false));
        let k = ok.clone();
        let op = self.context.introspect().move_sink_input_by_index(
            stream,
            device,
            Some(Box::new(move |success| k.set(success))),
        );
        self.wait(op)?;
        check(ok.get(), || crate::t!("chuyển luồng #{} sang thiết bị #{}", stream, device))
    }

    /// Đặt thiết bị phát mặc định (cho các ứng dụng không có quy tắc riêng).
    fn set_default_device(&mut self, name: &str) -> Result<()> {
        let ok = Rc::new(Cell::new(false));
        let k = ok.clone();
        let op = self.context.set_default_sink(name, move |success| k.set(success));
        self.wait(op)?;
        check(ok.get(), || crate::t!("đặt thiết bị mặc định '{}'", name))
    }

    fn set_stream_volume(&mut self, stream: &Stream, percent: u32) -> Result<()> {
        let mut cv = ChannelVolumes::default();
        cv.set(stream.channels.max(1), percent_to_volume(percent));
        let ok = Rc::new(Cell::new(false));
        let k = ok.clone();
        let op = self.context.introspect().set_sink_input_volume(
            stream.index,
            &cv,
            Some(Box::new(move |success| k.set(success))),
        );
        self.wait(op)?;
        check(ok.get(), || crate::t!("đặt âm lượng luồng #{}", stream.index))
    }

    /// Danh sách module đang nạp: (index, tham số).
    fn modules(&mut self) -> Result<Vec<(u32, String)>> {
        let out = Rc::new(RefCell::new(Vec::new()));
        let o = out.clone();
        let op = self.context.introspect().get_module_info_list(move |r| {
            if let ListResult::Item(m) = r {
                o.borrow_mut()
                    .push((m.index, m.argument.as_deref().unwrap_or_default().to_string()));
            }
        });
        self.wait(op)?;
        let v = std::mem::take(&mut *out.borrow_mut());
        Ok(v)
    }

    fn load_module(&mut self, name: &str, args: &str) -> Result<u32> {
        let idx = Rc::new(Cell::new(pulse::def::INVALID_INDEX));
        let k = idx.clone();
        let op = self.context.introspect().load_module(name, args, move |i| k.set(i));
        self.wait(op)?;
        let i = idx.get();
        if i == pulse::def::INVALID_INDEX {
            return Err(Error::Failed(crate::t!("nạp module {}", name)));
        }
        Ok(i)
    }

    fn unload_module(&mut self, index: u32) -> Result<()> {
        let ok = Rc::new(Cell::new(false));
        let k = ok.clone();
        let op = self.context.introspect().unload_module(index, move |s| k.set(s));
        self.wait(op)?;
        check(ok.get(), || crate::t!("gỡ module #{}", index))
    }

    fn set_device_volume(&mut self, device: &Device, percent: u32) -> Result<()> {
        let mut cv = ChannelVolumes::default();
        cv.set(device.channels.max(1), percent_to_volume(percent));
        let ok = Rc::new(Cell::new(false));
        let k = ok.clone();
        let op = self.context.introspect().set_sink_volume_by_index(
            device.index,
            &cv,
            Some(Box::new(move |s| k.set(s))),
        );
        self.wait(op)?;
        check(ok.get(), || crate::t!("đặt âm lượng thiết bị #{}", device.index))
    }

    fn set_device_mute(&mut self, device: u32, mute: bool) -> Result<()> {
        let ok = Rc::new(Cell::new(false));
        let k = ok.clone();
        let op = self.context.introspect().set_sink_mute_by_index(
            device,
            mute,
            Some(Box::new(move |s| k.set(s))),
        );
        self.wait(op)?;
        check(ok.get(), || crate::t!("tắt/bật tiếng thiết bị #{}", device))
    }

    /// Đổi cổng của thiết bị (VD: loa trong <-> jack tai nghe).
    fn set_device_port(&mut self, device: u32, port: &str) -> Result<()> {
        let ok = Rc::new(Cell::new(false));
        let k = ok.clone();
        let op = self.context.introspect().set_sink_port_by_index(
            device,
            port,
            Some(Box::new(move |success| k.set(success))),
        );
        self.wait(op)?;
        check(ok.get(), || crate::t!("đổi cổng '{}' của thiết bị #{}", port, device))
    }

    /// Đăng ký nhận sự kiện thay đổi thiết bị / luồng / cổng.
    fn subscribe(&mut self) -> Result<()> {
        let d = self.dirty.clone();
        self.context
            .set_subscribe_callback(Some(Box::new(move |_fac, _op, _idx| d.set(true))));
        let mask = InterestMaskSet::SINK
            | InterestMaskSet::SINK_INPUT
            | InterestMaskSet::CARD
            | InterestMaskSet::SERVER;
        let ok = Rc::new(Cell::new(false));
        let k = ok.clone();
        let op = self.context.subscribe(mask, move |success| k.set(success));
        self.wait(op)?;
        check(ok.get(), || crate::t!("đăng ký nhận sự kiện"))
    }

    /// Chặn cho tới khi có thay đổi (cần gọi `subscribe` trước).
    /// Gom các sự kiện đến dồn dập thành một lần.
    fn wait_for_change(&mut self) -> Result<()> {
        while !self.dirty.get() {
            iterate(&mut self.mainloop, true)?;
        }
        // Gom các sự kiện còn chờ để không xử lý lặp.
        loop {
            match self.mainloop.iterate(false) {
                IterateResult::Success(n) if n > 0 => continue,
                IterateResult::Success(_) => break,
                IterateResult::Quit(_) => return Err(Error::Pulse(crate::t!("mainloop đã dừng"))),
                IterateResult::Err(e) => return Err(Error::Pulse(e.to_string().unwrap_or_default())),
            }
        }
        self.dirty.set(false);
        Ok(())
    }

    fn set_stream_mute(&mut self, stream: u32, mute: bool) -> Result<()> {
        let ok = Rc::new(Cell::new(false));
        let k = ok.clone();
        let op = self.context.introspect().set_sink_input_mute(
            stream,
            mute,
            Some(Box::new(move |success| k.set(success))),
        );
        self.wait(op)?;
        check(ok.get(), || crate::t!("tắt/bật tiếng luồng #{}", stream))
    }
}

impl Drop for PulseBackend {
    fn drop(&mut self) {
        self.context.disconnect();
    }
}

fn iterate(mainloop: &mut Mainloop, block: bool) -> Result<()> {
    match mainloop.iterate(block) {
        IterateResult::Success(_) => Ok(()),
        IterateResult::Quit(_) => Err(Error::Pulse(crate::t!("mainloop đã dừng"))),
        IterateResult::Err(e) => Err(Error::Pulse(e.to_string().unwrap_or_default())),
    }
}

fn check(ok: bool, what: impl FnOnce() -> String) -> Result<()> {
    if ok { Ok(()) } else { Err(Error::Failed(what())) }
}

pub fn volume_to_percent(v: Volume) -> u32 {
    ((v.0 as f64 / Volume::NORMAL.0 as f64) * 100.0).round() as u32
}

pub fn percent_to_volume(p: u32) -> Volume {
    let p = p.min(MAX_VOLUME_PERCENT) as f64;
    Volume((p / 100.0 * Volume::NORMAL.0 as f64).round() as u32)
}

fn device_from(info: &SinkInfo, default: Option<&str>) -> Device {
    let name = info.name.as_deref().unwrap_or_default().to_string();
    let bus = info.proplist.get_str(properties::DEVICE_BUS);
    Device {
        index: info.index,
        kind: DeviceKind::classify(&name, bus.as_deref()),
        description: info.description.as_deref().unwrap_or(&name).to_string(),
        is_default: default == Some(name.as_str()),
        running: info.state == SinkState::Running,
        volume_percent: volume_to_percent(info.volume.avg()),
        muted: info.mute,
        channels: info.volume.len(),
        monitor_source: info.monitor_source_name.as_deref().unwrap_or_default().to_string(),
        owner_module: info.owner_module,
        combo_members: Vec::new(),
        ports: info.ports.iter().map(port_from).collect(),
        active_port: info
            .active_port
            .as_ref()
            .and_then(|p| p.name.as_deref().map(str::to_string)),
        name,
    }
}

fn port_from(p: &SinkPortInfo) -> Port {
    let name = p.name.as_deref().unwrap_or_default().to_string();
    Port {
        kind: PortKind::classify(&name),
        description: p.description.as_deref().unwrap_or(&name).to_string(),
        plugged: match p.available {
            PortAvailable::Yes => Some(true),
            PortAvailable::No => Some(false),
            _ => None,
        },
        name,
    }
}

fn stream_from(info: &SinkInputInfo) -> Stream {
    let p = &info.proplist;
    Stream {
        index: info.index,
        app_name: p
            .get_str(properties::APPLICATION_NAME)
            .or_else(|| info.name.as_deref().map(str::to_string))
            .unwrap_or_default(),
        binary: p.get_str(properties::APPLICATION_PROCESS_BINARY),
        pid: p
            .get_str(properties::APPLICATION_PROCESS_ID)
            .and_then(|s| s.parse().ok()),
        media_name: p.get_str(properties::MEDIA_NAME),
        icon_name: p.get_str(properties::APPLICATION_ICON_NAME),
        device_index: info.sink,
        channels: info.volume.len(),
        volume_percent: volume_to_percent(info.volume.avg()),
        muted: info.mute,
        corked: info.corked,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_roundtrip() {
        for p in [0, 1, 50, 100, 150] {
            assert_eq!(volume_to_percent(percent_to_volume(p)), p);
        }
        assert_eq!(volume_to_percent(percent_to_volume(400)), MAX_VOLUME_PERCENT);
    }
}
