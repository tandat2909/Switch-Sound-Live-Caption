//! Backend macOS (14.2+): Core Audio.
//!
//! - Thiết bị: `kAudioHardwarePropertyDevices`, chỉ lấy thiết bị có luồng ra. `Device::name` là UID
//!   của Core Audio (ổn định qua các lần cắm lại, dùng trong quy tắc), `Device::index` là AudioObjectID.
//! - Luồng: mỗi tiến trình đang phát (`kAudioHardwarePropertyProcessObjectList` +
//!   `kAudioProcessPropertyIsRunningOutput`) là một [`Stream`], `index` = process object id.
//! - Chuyển ứng dụng / phát ra nhiều thiết bị: process tap + aggregate device, xem
//!   [`super::coreaudio_route`]. Định tuyến sống trong tiến trình đang chạy (app); thoát app thì
//!   các ứng dụng tự về thiết bị của chúng.
//! - Nhiều thiết bị: `routing::ensure_combo` gọi `load_module("module-combine-sink", ..)`;
//!   backend này giả lập module đó bằng một "thiết bị gộp" ảo (index từ [`COMBO_INDEX_BASE`]),
//!   chuyển luồng vào thiết bị gộp = một aggregate gồm mọi thiết bị thành viên.
//! - Âm lượng / tắt tiếng từng ứng dụng: macOS không có API, nên ứng dụng đi qua cùng bộ tap + phát lại và
//!   được nhân hệ số (`Level` trong `Registry`); mức mặc định ở thiết bị gốc thì không tạo tap.
//! - Không có: cổng / trạng thái jack (macOS không có API công khai).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use objc2_core_audio::{
    kAudioDevicePropertyDataSource, kAudioDevicePropertyDeviceIsRunningSomewhere, kAudioDevicePropertyDeviceUID,
    kAudioDevicePropertyMute, kAudioDevicePropertyStreamConfiguration, kAudioDevicePropertyTransportType,
    kAudioDevicePropertyVolumeScalar, kAudioHardwarePropertyDefaultOutputDevice, kAudioHardwarePropertyDevices,
    kAudioHardwarePropertyProcessObjectList, kAudioObjectPropertyElementMain, kAudioObjectPropertyName,
    kAudioObjectPropertyScopeOutput, kAudioProcessPropertyBundleID, kAudioProcessPropertyDevices,
    kAudioProcessPropertyIsRunningOutput, kAudioProcessPropertyPID, AudioObjectAddPropertyListener, AudioObjectID,
    AudioObjectPropertyAddress,
};
use objc2_core_audio_types::AudioBuffer;

use super::coreaudio_route::{registry, Combo, Route};
use super::coreaudio_sys::{self as sys, SYSTEM};
use super::coreaudio_util::{
    app_display_name, builtin_port, kind_from_transport, needs_route, percent_to_scalar, scalar_to_percent, ComboArgs,
    Level, COMBO_INDEX_BASE, OWN_UID_PREFIX,
};
use super::{AudioBackend, Caps, MAX_VOLUME_PERCENT};
use crate::error::{Error, Result};
use crate::model::{Device, DeviceKind, Stream};

pub struct CoreAudioBackend {
    /// Lần đánh thức cuối đã xử lý (xem [`NOTIFY`]).
    seen: u64,
    /// Chữ ký trạng thái lần trước (cho phần phải dò định kỳ).
    signature: u64,
}

fn output_addr(selector: u32, element: u32) -> AudioObjectPropertyAddress {
    sys::addr(selector, kAudioObjectPropertyScopeOutput, element)
}

fn unsupported<T>(what: &str) -> Result<T> {
    Err(Error::Unsupported(format!("macOS: {what}")))
}

// ---------------------------------------------------------------------------
// Thiết bị
// ---------------------------------------------------------------------------

/// Số kênh ra (tổng `mNumberChannels` của AudioBufferList cấu hình luồng ra).
fn output_channels(dev: AudioObjectID) -> usize {
    let Ok(raw) = sys::get_bytes(dev, &output_addr(kAudioDevicePropertyStreamConfiguration, kAudioObjectPropertyElementMain))
    else {
        return 0;
    };
    // AudioBufferList { mNumberBuffers: u32, mBuffers: [AudioBuffer] } — mBuffers căn theo con trỏ.
    let bytes = raw.len() * 8;
    let p = raw.as_ptr().cast::<u8>();
    let n = unsafe { p.cast::<u32>().read_unaligned() } as usize;
    let first = std::mem::offset_of!(objc2_core_audio_types::AudioBufferList, mBuffers);
    let sz = std::mem::size_of::<AudioBuffer>();
    (0..n)
        .take_while(|i| first + (i + 1) * sz <= bytes)
        .map(|i| unsafe { p.add(first + i * sz).cast::<AudioBuffer>().read_unaligned() }.mNumberChannels as usize)
        .sum()
}

/// Phần tử điều khiển âm lượng / tắt tiếng: phần tử chính nếu có, không thì kênh 1, 2.
fn control_elements(dev: AudioObjectID, selector: u32) -> Vec<u32> {
    if sys::has(dev, &output_addr(selector, kAudioObjectPropertyElementMain)) {
        return vec![kAudioObjectPropertyElementMain];
    }
    (1..=2).filter(|&c| sys::has(dev, &output_addr(selector, c))).collect()
}

fn read_volume(dev: AudioObjectID) -> u32 {
    let els = control_elements(dev, kAudioDevicePropertyVolumeScalar);
    let vals: Vec<f32> = els
        .iter()
        .filter_map(|&e| sys::get::<f32>(dev, &output_addr(kAudioDevicePropertyVolumeScalar, e)).ok())
        .collect();
    if vals.is_empty() {
        return 100; // thiết bị không chỉnh được âm lượng (HDMI...): coi như tối đa
    }
    scalar_to_percent(vals.iter().sum::<f32>() / vals.len() as f32)
}

fn read_mute(dev: AudioObjectID) -> bool {
    control_elements(dev, kAudioDevicePropertyMute)
        .first()
        .and_then(|&e| sys::get::<u32>(dev, &output_addr(kAudioDevicePropertyMute, e)).ok())
        .is_some_and(|m| m != 0)
}

fn device_uid(dev: AudioObjectID) -> Result<String> {
    sys::get_string(dev, &sys::global(kAudioDevicePropertyDeviceUID))
}

fn default_output() -> Result<AudioObjectID> {
    sys::get(SYSTEM, &sys::global(kAudioHardwarePropertyDefaultOutputDevice))
}

/// AudioObjectID của các thiết bị phát thật (bỏ thiết bị chỉ thu và aggregate của chính app).
fn output_device_ids() -> Result<Vec<(AudioObjectID, String)>> {
    let ids: Vec<AudioObjectID> = sys::get_vec(SYSTEM, &sys::global(kAudioHardwarePropertyDevices))?;
    Ok(ids
        .into_iter()
        .filter(|&id| super::coreaudio_route::stream_count(id, true) > 0)
        .filter_map(|id| device_uid(id).ok().map(|u| (id, u)))
        .filter(|(_, u)| !u.starts_with(OWN_UID_PREFIX))
        .collect())
}

fn device_from(id: AudioObjectID, uid: String, default: AudioObjectID) -> Device {
    let label = sys::get_string(id, &sys::global(kAudioObjectPropertyName)).unwrap_or_default();
    let transport: u32 = sys::get(id, &sys::global(kAudioDevicePropertyTransportType)).unwrap_or(0);
    let data_source = sys::get::<u32>(id, &output_addr(kAudioDevicePropertyDataSource, kAudioObjectPropertyElementMain)).ok();
    let port = builtin_port(transport, data_source, &label);
    Device {
        index: id,
        kind: kind_from_transport(transport),
        description: if label.is_empty() { uid.clone() } else { label },
        is_default: id == default,
        running: sys::get::<u32>(id, &sys::global(kAudioDevicePropertyDeviceIsRunningSomewhere)).unwrap_or(0) != 0,
        volume_percent: read_volume(id),
        muted: read_mute(id),
        channels: output_channels(id).clamp(1, u8::MAX as usize) as u8,
        monitor_source: uid.clone(),
        active_port: port.as_ref().map(|p| p.name.clone()),
        ports: port.into_iter().collect(),
        owner_module: None,
        combo_members: Vec::new(),
        name: uid,
    }
}

fn combo_device(c: &Combo) -> Device {
    Device {
        index: c.index,
        name: c.name.clone(),
        description: c.description.clone(),
        kind: DeviceKind::Combo,
        is_default: false,
        running: true,
        volume_percent: 100,
        muted: false,
        channels: 2,
        monitor_source: String::new(),
        ports: Vec::new(),
        active_port: None,
        owner_module: Some(c.index),
        combo_members: c.members.clone(),
    }
}

// ---------------------------------------------------------------------------
// Tiến trình (luồng)
// ---------------------------------------------------------------------------

fn process_ids() -> Result<Vec<AudioObjectID>> {
    sys::get_vec(SYSTEM, &sys::global(kAudioHardwarePropertyProcessObjectList))
}

fn is_running_output(p: AudioObjectID) -> bool {
    sys::get::<u32>(p, &sys::global(kAudioProcessPropertyIsRunningOutput)).unwrap_or(0) != 0
}

/// Thiết bị phát tiến trình tự chọn (không tính route của Switch Sound).
fn process_device(p: AudioObjectID, outputs: &[(AudioObjectID, String)], default: AudioObjectID) -> AudioObjectID {
    let a = output_addr(kAudioProcessPropertyDevices, kAudioObjectPropertyElementMain);
    sys::get_vec::<AudioObjectID>(p, &a)
        .unwrap_or_default()
        .into_iter()
        .find(|d| outputs.iter().any(|(o, _)| o == d))
        .unwrap_or(default)
}

fn own_pid() -> i32 {
    std::process::id() as i32
}

/// Tiến trình khác của chính Switch Sound (GUI đang thu phụ đề, CLI đang giữ route…): chương trình
/// nằm cùng thư mục với chương trình đang chạy. Không coi chúng là "ứng dụng đang phát".
fn is_sibling(path: Option<&str>) -> bool {
    static DIR: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    let dir = DIR.get_or_init(|| std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())));
    match (dir, path.map(std::path::Path::new).and_then(|p| p.parent())) {
        (Some(d), Some(p)) => d == p,
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Sự kiện
// ---------------------------------------------------------------------------

/// Bộ đếm đánh thức dùng chung: listener của Core Audio tăng số rồi báo condvar.
/// Đăng ký listener một lần cho cả tiến trình, không có dữ liệu riêng nên không phải giải phóng.
static NOTIFY: (Mutex<u64>, Condvar) = (Mutex::new(0), Condvar::new());
static LISTENING: AtomicBool = AtomicBool::new(false);

unsafe extern "C-unwind" fn on_property_change(
    _obj: AudioObjectID,
    _n: u32,
    _addrs: std::ptr::NonNull<AudioObjectPropertyAddress>,
    _client: *mut std::ffi::c_void,
) -> i32 {
    let mut g = NOTIFY.0.lock().unwrap_or_else(|e| e.into_inner());
    *g = g.wrapping_add(1);
    NOTIFY.1.notify_all();
    0
}

fn notify_count() -> u64 {
    *NOTIFY.0.lock().unwrap_or_else(|e| e.into_inner())
}

/// FNV-1a trên các số: chữ ký rẻ của trạng thái để phát hiện thay đổi khi dò định kỳ.
fn fnv(values: impl IntoIterator<Item = u32>) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for v in values {
        for b in v.to_le_bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
    }
    h
}

/// Tiến trình đang phát + thiết bị + mặc định. `IsRunningOutput` của từng tiến trình không
/// báo qua listener của đối tượng hệ thống, nên phần này phải dò định kỳ.
fn signature() -> u64 {
    let mut v = Vec::new();
    for p in process_ids().unwrap_or_default() {
        if is_running_output(p) {
            v.push(p);
        }
    }
    v.push(u32::MAX);
    v.extend(sys::get_vec::<AudioObjectID>(SYSTEM, &sys::global(kAudioHardwarePropertyDevices)).unwrap_or_default());
    v.push(default_output().unwrap_or(0));
    fnv(v)
}

/// Gỡ route của các tiến trình đã thoát.
fn prune_routes(alive: &[AudioObjectID]) {
    let dead: Vec<Route> = {
        let mut reg = registry();
        // Tiến trình đã thoát: quên luôn mức âm lượng của nó.
        reg.levels.retain(|(p, _)| alive.contains(p));
        let gone: Vec<AudioObjectID> = reg.routes.iter().map(|(p, _)| *p).filter(|p| !alive.contains(p)).collect();
        gone.into_iter().filter_map(|p| reg.take_route(p)).collect()
    };
    drop(dead); // huỷ tap / aggregate ngoài khoá
}

/// Đưa ứng dụng về đúng trạng thái theo mức âm lượng hiện tại của nó:
/// - đang có route: đổi hệ số ngay; nếu route chỉ để chỉnh âm lượng (ra đúng thiết bị gốc) mà mức đã về
///   mặc định thì gỡ route, ứng dụng phát thẳng lại (hết trễ);
/// - chưa có route và mức khác mặc định: tạo route ra đúng thiết bị ứng dụng đang dùng, kèm hệ số.
fn retune(stream: AudioObjectID) -> Result<()> {
    let outputs = output_device_ids()?;
    let natural = process_device(stream, &outputs, default_output().unwrap_or(0));
    let natural_uid = outputs.iter().find(|(id, _)| *id == natural).map(|(_, u)| u.clone());

    // Đọc mức và route trong CÙNG một lần khoá: luồng khác (watcher / worker) không chen vào giữa được.
    let (stale, gain) = {
        let mut reg = registry();
        let level = reg.level(stream);
        let gain = level.gain(MAX_VOLUME_PERCENT);
        let stale = match reg.route(stream) {
            Some(r) => {
                let at_natural = r.targets.len() == 1 && r.targets.first() == natural_uid.as_ref();
                if needs_route(at_natural, level) {
                    r.set_gain(gain);
                    return Ok(());
                }
                reg.take_route(stream)
            }
            None if level.is_default() => return Ok(()),
            None => None,
        };
        (stale, gain)
    };
    if stale.is_some() {
        drop(stale); // huỷ tap / aggregate ngoài khoá
        return Ok(());
    }

    let Some(uid) = natural_uid else {
        return Err(Error::DeviceNotFound(format!("#{natural}")));
    };
    let pid = sys::get::<i32>(stream, &sys::global(kAudioProcessPropertyPID)).unwrap_or(0);
    let label = sys::process_name(pid).unwrap_or_else(|| format!("#{stream}"));
    let route = Route::new(stream, &label, &[(natural, uid)], natural, gain)?;
    let replaced = {
        let mut reg = registry();
        // Mức có thể vừa đổi trong lúc tạo tap (ngoài khoá): áp mức mới nhất trước khi đưa vào sổ.
        route.set_gain(reg.level(stream).gain(MAX_VOLUME_PERCENT));
        let old = reg.take_route(stream);
        reg.routes.push((stream, route));
        old
    };
    drop(replaced);
    Ok(())
}

/// Đặt mức âm lượng phần mềm cho ứng dụng rồi áp dụng. Lỗi tạo route thì trả mức cũ lại.
fn set_level(stream: AudioObjectID, change: impl FnOnce(Level) -> Level) -> Result<()> {
    if !process_ids()?.contains(&stream) {
        return Err(Error::StreamNotFound(format!("#{stream}")));
    }
    let old = registry().level(stream);
    let new = change(old);
    registry().set_level(stream, new);
    retune(stream).inspect_err(|_| registry().set_level(stream, old))
}

impl AudioBackend for CoreAudioBackend {
    fn connect(_client_name: &str) -> Result<Self> {
        // Process object list chỉ có từ macOS 14.2 (cùng lúc với process tap).
        if !sys::has(SYSTEM, &sys::global(kAudioHardwarePropertyProcessObjectList)) {
            return Err(Error::Unsupported("macOS < 14.2".into()));
        }
        registry().users += 1;
        Ok(CoreAudioBackend { seen: notify_count(), signature: signature() })
    }

    fn capabilities(&self) -> Caps {
        Caps {
            per_app_route: true,
            multi_device: true,
            jack_detect: false,
            port_switch: false,
            per_stream_capture: true,
            // Âm lượng / tắt tiếng từng ứng dụng: nhân hệ số trong bộ phát lại của process tap.
            stream_volume: true,
            set_default: true,
        }
    }

    /// Thiết bị không có điều khiển âm lượng ghi được (HDMI / DisplayPort, một số DAC USB): macOS không chỉnh được.
    fn fixed_volume_devices(&mut self) -> Result<Vec<String>> {
        Ok(output_device_ids()?
            .into_iter()
            .filter(|(id, _)| {
                !control_elements(*id, kAudioDevicePropertyVolumeScalar)
                    .into_iter()
                    .any(|e| sys::settable(*id, &output_addr(kAudioDevicePropertyVolumeScalar, e)))
            })
            .map(|(_, uid)| uid)
            .collect())
    }

    fn default_device_name(&mut self) -> Result<Option<String>> {
        let id = default_output()?;
        if id == 0 {
            return Ok(None);
        }
        Ok(device_uid(id).ok())
    }

    fn devices(&mut self) -> Result<Vec<Device>> {
        let default = default_output().unwrap_or(0);
        let mut v: Vec<Device> = output_device_ids()?.into_iter().map(|(id, uid)| device_from(id, uid, default)).collect();
        v.extend(registry().combos.iter().map(combo_device));
        v.sort_by_key(|d| d.index);
        Ok(v)
    }

    fn streams(&mut self) -> Result<Vec<Stream>> {
        let procs = process_ids()?;
        prune_routes(&procs);
        let outputs = output_device_ids()?;
        let default = default_output().unwrap_or(0);
        let me = own_pid();
        let reg = registry();
        let mut v = Vec::new();
        for p in procs {
            let running = is_running_output(p);
            let routed = reg.route(p);
            if !running && routed.is_none() {
                continue;
            }
            let Ok(pid) = sys::get::<i32>(p, &sys::global(kAudioProcessPropertyPID)) else { continue };
            if pid == me {
                continue; // IOProc phát lại của chính Switch Sound
            }
            let bundle = sys::get_string(p, &sys::global(kAudioProcessPropertyBundleID)).ok().filter(|b| !b.is_empty());
            let path = sys::process_path(pid);
            if is_sibling(path.as_deref()) {
                continue; // thu âm / phát lại của tiến trình Switch Sound khác (GUI, CLI)
            }
            let pname = sys::process_name(pid);
            let binary = path
                .as_deref()
                .and_then(|p| p.rsplit('/').next())
                .map(str::to_string)
                .or_else(|| pname.clone());
            v.push(Stream {
                index: p,
                app_name: app_display_name(path.as_deref(), pname.as_deref(), bundle.as_deref()),
                binary,
                pid: u32::try_from(pid).ok(),
                media_name: None,
                icon_name: bundle,
                device_index: routed.map(|r| r.device_index).unwrap_or_else(|| process_device(p, &outputs, default)),
                channels: 2,
                volume_percent: reg.level(p).percent,
                muted: reg.level(p).muted,
                corked: !running,
            });
        }
        v.sort_by_key(|s| s.index);
        Ok(v)
    }

    fn move_stream(&mut self, stream: u32, device: u32) -> Result<()> {
        let outputs = output_device_ids()?;
        let lookup = |uid: &str| outputs.iter().find(|(_, u)| u == uid).cloned();

        // Đích: một thiết bị thật, hoặc thiết bị gộp ảo (nhiều thiết bị).
        let targets: Vec<(AudioObjectID, String)> = if device >= COMBO_INDEX_BASE {
            let members = registry()
                .combos
                .iter()
                .find(|c| c.index == device)
                .map(|c| c.members.clone())
                .ok_or_else(|| Error::DeviceNotFound(format!("#{device}")))?;
            members.iter().filter_map(|m| lookup(m)).collect()
        } else {
            outputs.iter().filter(|(id, _)| *id == device).cloned().collect()
        };
        if targets.is_empty() {
            return Err(Error::DeviceNotFound(format!("#{device}")));
        }
        if !process_ids()?.contains(&stream) {
            return Err(Error::StreamNotFound(format!("#{stream}")));
        }

        let uids: Vec<String> = targets.iter().map(|(_, u)| u.clone()).collect();
        if registry().route(stream).is_some_and(|r| r.targets == uids) {
            return Ok(()); // đã đúng chỗ
        }
        // Gỡ route cũ trước (bản gốc bật tiếng lại), drop ngoài khoá.
        let old = registry().take_route(stream);
        drop(old);

        // Về đúng thiết bị ứng dụng tự chọn và âm lượng mặc định: không cần tap, phát thẳng.
        let natural = process_device(stream, &outputs, default_output().unwrap_or(0));
        let level = registry().level(stream);
        if !needs_route(targets.len() == 1 && targets[0].0 == natural, level) {
            return Ok(());
        }

        let pid = sys::get::<i32>(stream, &sys::global(kAudioProcessPropertyPID)).unwrap_or(0);
        let label = sys::process_name(pid).unwrap_or_else(|| format!("#{stream}"));
        let route = Route::new(stream, &label, &targets, device, level.gain(MAX_VOLUME_PERCENT))?;
        // Luồng khác (watcher / worker) vừa kịp tạo route cho cùng ứng dụng: giữ route mới nhất.
        let replaced = {
            let mut reg = registry();
            let old = reg.take_route(stream);
            reg.routes.push((stream, route));
            old
        };
        drop(replaced);
        Ok(())
    }

    fn set_default_device(&mut self, name: &str) -> Result<()> {
        let (id, _) = output_device_ids()?
            .into_iter()
            .find(|(_, u)| u == name)
            .ok_or_else(|| Error::DeviceNotFound(name.into()))?;
        sys::set(SYSTEM, &sys::global(kAudioHardwarePropertyDefaultOutputDevice), &id)
    }

    /// macOS không có API âm lượng cho ứng dụng khác: âm thanh đi qua process tap rồi được nhân hệ số
    /// khi phát lại (trễ thêm khoảng 10–30 ms khi mức khác 100%; về 100% thì phát thẳng lại).
    fn set_stream_volume(&mut self, stream: &Stream, percent: u32) -> Result<()> {
        let percent = percent.min(MAX_VOLUME_PERCENT);
        set_level(stream.index, |l| Level { percent, ..l })
    }

    fn set_stream_mute(&mut self, stream: u32, mute: bool) -> Result<()> {
        set_level(stream, |l| Level { muted: mute, ..l })
    }

    fn set_device_volume(&mut self, device: &Device, percent: u32) -> Result<()> {
        if device.is_combo() {
            return unsupported("âm lượng thiết bị gộp");
        }
        let v = percent_to_scalar(percent);
        let els = control_elements(device.index, kAudioDevicePropertyVolumeScalar);
        let els: Vec<u32> = els
            .into_iter()
            .filter(|&e| sys::settable(device.index, &output_addr(kAudioDevicePropertyVolumeScalar, e)))
            .collect();
        if els.is_empty() {
            return Err(Error::Failed(crate::t!("thiết bị '{}' không cho chỉnh âm lượng", device.description)));
        }
        for e in els {
            sys::set(device.index, &output_addr(kAudioDevicePropertyVolumeScalar, e), &v)?;
        }
        Ok(())
    }

    fn set_device_mute(&mut self, device: u32, mute: bool) -> Result<()> {
        if device >= COMBO_INDEX_BASE {
            return unsupported("tắt tiếng thiết bị gộp");
        }
        let els: Vec<u32> = control_elements(device, kAudioDevicePropertyMute)
            .into_iter()
            .filter(|&e| sys::settable(device, &output_addr(kAudioDevicePropertyMute, e)))
            .collect();
        if els.is_empty() {
            return Err(Error::Failed(crate::t!("thiết bị #{} không cho tắt tiếng", device)));
        }
        let m: u32 = mute as u32;
        for e in els {
            sys::set(device, &output_addr(kAudioDevicePropertyMute, e), &m)?;
        }
        Ok(())
    }

    fn set_device_port(&mut self, _device: u32, _port: &str) -> Result<()> {
        unsupported("đổi cổng thiết bị")
    }

    /// Thiết bị gộp ảo dưới dạng "module" (để `routing::cleanup_combos` gỡ được).
    fn modules(&mut self) -> Result<Vec<(u32, String)>> {
        Ok(registry()
            .combos
            .iter()
            .map(|c| {
                let a = ComboArgs { sink_name: c.name.clone(), members: c.members.clone(), description: None };
                (c.index, a.to_args())
            })
            .collect())
    }

    /// Chỉ giả lập `module-combine-sink` (thiết bị gộp); module khác không có trên macOS.
    fn load_module(&mut self, name: &str, args: &str) -> Result<u32> {
        if name != "module-combine-sink" {
            return unsupported(name);
        }
        let a = ComboArgs::parse(args).ok_or_else(|| Error::Failed(crate::t!("nạp module {}", name)))?;
        let mut reg = registry();
        if let Some(c) = reg.combos.iter().find(|c| c.name == a.sink_name) {
            return Ok(c.index);
        }
        let index = COMBO_INDEX_BASE + reg.next_combo;
        reg.next_combo = reg.next_combo.wrapping_add(1) % 0x0fff_ffff;
        let description = a.description.unwrap_or_else(|| format!("Switch Sound: {}", a.members.join(" + ")));
        reg.combos.push(Combo { index, name: a.sink_name, description, members: a.members });
        Ok(index)
    }

    fn unload_module(&mut self, index: u32) -> Result<()> {
        let removed: Vec<Route> = {
            let mut reg = registry();
            let Some(i) = reg.combos.iter().position(|c| c.index == index) else {
                return Err(Error::Failed(crate::t!("gỡ module #{}", index)));
            };
            reg.combos.remove(i);
            // Ứng dụng còn đang phát vào thiết bị gộp này: gỡ route (về thiết bị của chính nó).
            let using: Vec<AudioObjectID> =
                reg.routes.iter().filter(|(_, r)| r.device_index == index).map(|(p, _)| *p).collect();
            using.into_iter().filter_map(|p| reg.take_route(p)).collect()
        };
        drop(removed);
        Ok(())
    }

    /// Nghe thay đổi danh sách thiết bị, thiết bị mặc định và danh sách tiến trình.
    fn subscribe(&mut self) -> Result<()> {
        if LISTENING.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        for sel in [
            kAudioHardwarePropertyDevices,
            kAudioHardwarePropertyDefaultOutputDevice,
            kAudioHardwarePropertyProcessObjectList,
        ] {
            let a = sys::global(sel);
            let st = unsafe {
                AudioObjectAddPropertyListener(
                    SYSTEM,
                    std::ptr::NonNull::from(&a),
                    Some(on_property_change),
                    std::ptr::null_mut(),
                )
            };
            if let Err(e) = sys::check(st, || "đăng ký nhận sự kiện".into()) {
                LISTENING.store(false, Ordering::SeqCst);
                return Err(e);
            }
        }
        self.seen = notify_count();
        self.signature = signature();
        Ok(())
    }

    /// Chặn tới khi listener báo thay đổi, hoặc lần dò định kỳ (1 giây) thấy tiến trình
    /// bắt đầu / ngừng phát. Gom các sự kiện dồn dập trong ~100 ms thành một lần.
    fn wait_for_change(&mut self) -> Result<()> {
        loop {
            let deadline = Instant::now() + Duration::from_secs(1);
            let mut g = NOTIFY.0.lock().unwrap_or_else(|e| e.into_inner());
            while *g == self.seen {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                g = NOTIFY.1.wait_timeout(g, left).unwrap_or_else(|e| e.into_inner()).0;
            }
            let woke = *g != self.seen;
            drop(g);
            if woke {
                std::thread::sleep(Duration::from_millis(100));
                self.seen = notify_count();
                self.signature = signature();
                return Ok(());
            }
            let sig = signature();
            if sig != self.signature {
                self.signature = sig;
                return Ok(());
            }
        }
    }
}

impl Drop for CoreAudioBackend {
    fn drop(&mut self) {
        // Backend cuối cùng của tiến trình đóng: gỡ mọi route và thiết bị gộp.
        let (routes, _combos) = {
            let mut reg = registry();
            reg.users = reg.users.saturating_sub(1);
            if reg.users > 0 {
                return;
            }
            reg.levels.clear();
            (std::mem::take(&mut reg.routes), std::mem::take(&mut reg.combos))
        };
        drop(routes);
    }
}
