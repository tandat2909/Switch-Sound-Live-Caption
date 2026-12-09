//! Chuyển âm thanh từng ứng dụng trên macOS 14.2+ bằng Core Audio process tap.
//!
//! macOS không có API đổi thiết bị phát cho từng ứng dụng. Cách làm (không cần driver):
//!
//! 1. [`ProcessTap`]: tạo `CATapDescription` cho tiến trình (process object), kiểu
//!    "muted when tapped" — bản gốc bị tắt tiếng chừng nào tap còn được đọc.
//! 2. [`Aggregate`]: aggregate device riêng tư (private, chỉ tiến trình này thấy) gồm tap đó
//!    và các thiết bị phát đích. Thiết bị đầu tiên làm đồng hồ chính; các thiết bị còn lại
//!    bật bù lệch đồng hồ (drift compensation). Đây cũng là cách phát ra nhiều thiết bị:
//!    cả hai bản đều do Switch Sound phát nên khớp nhau (xem docs/ke-hoach-trien-khai.md, 1.2).
//! 3. [`IoProc`]: IOProc trên aggregate chép luồng vào từ tap ra các luồng ra của từng
//!    thiết bị đích ([`PlayThrough`]).
//!
//! Mọi thứ huỷ theo thứ tự ngược khi drop: dừng IOProc -> huỷ aggregate -> huỷ tap (tiến trình
//! gốc tự bật tiếng lại). Nếu app bị kill, macOS tự gỡ tap / aggregate riêng tư của tiến trình.
//!
//! Thu âm cho phụ đề ([`TapCapture`]) dùng cùng cơ chế với tap không tắt tiếng.
//!
//! Cần quyền "Ghi âm thanh hệ thống" (NSAudioCaptureUsageDescription trong Info.plist).
//! Chưa có quyền thì tap vẫn tạo được nhưng chỉ nhận im lặng.

use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

use objc2::rc::Retained;
use objc2::AnyThread;
use objc2_core_audio::{
    kAudioAggregateDeviceIsPrivateKey, kAudioAggregateDeviceIsStackedKey, kAudioAggregateDeviceMainSubDeviceKey,
    kAudioAggregateDeviceNameKey, kAudioAggregateDeviceSubDeviceListKey, kAudioAggregateDeviceTapAutoStartKey,
    kAudioAggregateDeviceTapListKey, kAudioAggregateDeviceUIDKey, kAudioDevicePropertyIOProcStreamUsage,
    kAudioDevicePropertyNominalSampleRate, kAudioDevicePropertyStreams, kAudioHardwarePropertyDefaultOutputDevice,
    kAudioHardwarePropertyProcessObjectList, kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeInput,
    kAudioObjectPropertyScopeOutput, kAudioSubDeviceDriftCompensationKey, kAudioSubDeviceUIDKey,
    kAudioSubTapDriftCompensationKey, kAudioSubTapUIDKey, AudioDeviceCreateIOProcID, AudioDeviceDestroyIOProcID,
    AudioDeviceIOProcID, AudioDeviceStart, AudioDeviceStop, AudioHardwareCreateAggregateDevice,
    AudioHardwareCreateProcessTap, AudioHardwareDestroyAggregateDevice, AudioHardwareDestroyProcessTap,
    AudioHardwareIOProcStreamUsage, AudioObjectID, CATapDescription, CATapMuteBehavior,
};
use objc2_core_audio_types::{AudioBuffer, AudioBufferList, AudioTimeStamp};
use objc2_core_foundation::{CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_foundation::{NSArray, NSNumber, NSString};

use super::coreaudio_sys as sys;
use super::coreaudio_util::{downmix_into, write_buffer_ramp, Level, OWN_UID_PREFIX};
use crate::error::{Error, Result};

// ---------------------------------------------------------------------------
// Tap
// ---------------------------------------------------------------------------

/// Một process tap; drop thì huỷ (`AudioHardwareDestroyProcessTap`).
pub struct ProcessTap {
    id: AudioObjectID,
    uid: String,
}

impl ProcessTap {
    /// Tap stereo cho một process object. `mute`: tắt tiếng bản gốc khi tap đang được đọc.
    pub fn new(process: AudioObjectID, mute: bool, name: &str) -> Result<ProcessTap> {
        let procs = NSArray::from_retained_slice(&[NSNumber::new_u32(process)]);
        let desc: Retained<CATapDescription> =
            unsafe { CATapDescription::initStereoMixdownOfProcesses(CATapDescription::alloc(), &procs) };
        unsafe {
            desc.setName(&NSString::from_str(name));
            desc.setPrivate(true);
            desc.setMuteBehavior(if mute { CATapMuteBehavior::MutedWhenTapped } else { CATapMuteBehavior::Unmuted });
        }
        let uid = unsafe { desc.UUID().UUIDString() }.to_string();
        let mut id: AudioObjectID = 0;
        let st = unsafe { AudioHardwareCreateProcessTap(Some(&desc), &mut id) };
        sys::check(st, || format!("tạo process tap cho #{process}"))?;
        if id == 0 {
            return Err(Error::Failed(format!("tạo process tap cho #{process}")));
        }
        Ok(ProcessTap { id, uid })
    }

    pub fn uid(&self) -> &str {
        &self.uid
    }
}

impl Drop for ProcessTap {
    fn drop(&mut self) {
        let st = unsafe { AudioHardwareDestroyProcessTap(self.id) };
        if st != 0 {
            eprintln!("coreaudio: huỷ tap #{}: {}", self.id, sys::status_text(st));
        }
    }
}

// ---------------------------------------------------------------------------
// Aggregate device
// ---------------------------------------------------------------------------

/// Aggregate device riêng tư; drop thì huỷ (`AudioHardwareDestroyAggregateDevice`).
pub struct Aggregate {
    id: AudioObjectID,
}

fn cfstr(s: &str) -> CFRetained<CFString> {
    CFString::from_str(s)
}

fn key(k: &std::ffi::CStr) -> CFRetained<CFString> {
    cfstr(k.to_str().unwrap_or_default())
}

type Dict = CFDictionary<CFString, CFType>;

fn dict(entries: &[(CFRetained<CFString>, &CFType)]) -> CFRetained<Dict> {
    let keys: Vec<&CFString> = entries.iter().map(|(k, _)| &**k).collect();
    let values: Vec<&CFType> = entries.iter().map(|(_, v)| *v).collect();
    Dict::from_slices(&keys, &values)
}

impl Aggregate {
    /// `outputs`: UID các thiết bị phát, thiết bị đầu làm đồng hồ chính; các thiết bị còn lại
    /// và tap bật bù lệch đồng hồ (drift compensation).
    pub fn new(name: &str, tap_uid: &str, outputs: &[String]) -> Result<Aggregate> {
        let main = outputs.first().ok_or_else(|| Error::Failed("aggregate không có thiết bị".into()))?;
        let uid = format!("{OWN_UID_PREFIX}{}", tap_uid);

        let yes: &CFType = CFBoolean::new(true);
        let no: &CFType = CFBoolean::new(false);
        let one = CFNumber::new_i32(1);
        let zero = CFNumber::new_i32(0);

        let subs: Vec<CFRetained<Dict>> = outputs
            .iter()
            .enumerate()
            .map(|(i, u)| {
                let u = cfstr(u);
                let drift: &CFType = if i == 0 { &zero } else { &one };
                dict(&[(key(kAudioSubDeviceUIDKey), &u), (key(kAudioSubDeviceDriftCompensationKey), drift)])
            })
            .collect();
        let sub_list = CFArray::from_retained_objects(&subs);

        let tap_uid_cf = cfstr(tap_uid);
        let tap = dict(&[(key(kAudioSubTapUIDKey), &tap_uid_cf), (key(kAudioSubTapDriftCompensationKey), yes)]);
        let tap_list = CFArray::from_retained_objects(&[tap]);

        let name_cf = cfstr(name);
        let uid_cf = cfstr(&uid);
        let main_cf = cfstr(main);
        let desc = dict(&[
            (key(kAudioAggregateDeviceNameKey), &name_cf),
            (key(kAudioAggregateDeviceUIDKey), &uid_cf),
            (key(kAudioAggregateDeviceMainSubDeviceKey), &main_cf),
            (key(kAudioAggregateDeviceIsPrivateKey), yes),
            (key(kAudioAggregateDeviceIsStackedKey), no),
            (key(kAudioAggregateDeviceTapAutoStartKey), yes),
            (key(kAudioAggregateDeviceSubDeviceListKey), &sub_list),
            (key(kAudioAggregateDeviceTapListKey), &tap_list),
        ]);

        let mut id: AudioObjectID = 0;
        let st = unsafe { AudioHardwareCreateAggregateDevice(desc.as_opaque(), NonNull::from(&mut id)) };
        sys::check(st, || format!("tạo aggregate device '{name}'"))?;
        Ok(Aggregate { id })
    }

    pub fn id(&self) -> AudioObjectID {
        self.id
    }

    pub fn sample_rate(&self) -> f64 {
        sys::get::<f64>(self.id, &sys::global(kAudioDevicePropertyNominalSampleRate)).unwrap_or(48_000.0)
    }
}

impl Drop for Aggregate {
    fn drop(&mut self) {
        let st = unsafe { AudioHardwareDestroyAggregateDevice(self.id) };
        if st != 0 {
            eprintln!("coreaudio: huỷ aggregate #{}: {}", self.id, sys::status_text(st));
        }
    }
}

/// Số luồng (AudioStream) của thiết bị theo hướng vào / ra.
pub fn stream_count(device: AudioObjectID, output: bool) -> usize {
    let scope = if output { kAudioObjectPropertyScopeOutput } else { kAudioObjectPropertyScopeInput };
    let a = sys::addr(kAudioDevicePropertyStreams, scope, kAudioObjectPropertyElementMain);
    sys::size_of_prop(device, &a).map(|n| n as usize / size_of::<AudioObjectID>()).unwrap_or(0)
}

// ---------------------------------------------------------------------------
// IOProc
// ---------------------------------------------------------------------------

/// Xử lý một chu kỳ IO. Chạy trên luồng thời gian thực của Core Audio:
/// không cấp phát, không khoá chờ, không in log.
pub trait IoHandler: Send + Sync + 'static {
    fn process(&self, input: &[AudioBuffer], output: &mut [AudioBuffer]);
}

unsafe fn buffers<'a>(list: NonNull<AudioBufferList>) -> &'a mut [AudioBuffer] {
    let l = list.as_ptr();
    let n = (*l).mNumberBuffers as usize;
    std::slice::from_raw_parts_mut(std::ptr::addr_of_mut!((*l).mBuffers).cast::<AudioBuffer>(), n)
}

/// Dữ liệu f32 của một AudioBuffer (rỗng nếu luồng bị tắt: mData = NULL).
pub fn samples(b: &AudioBuffer) -> &[f32] {
    if b.mData.is_null() {
        return &[];
    }
    unsafe { std::slice::from_raw_parts(b.mData.cast::<f32>(), b.mDataByteSize as usize / 4) }
}

pub fn samples_mut(b: &mut AudioBuffer) -> &mut [f32] {
    if b.mData.is_null() {
        return &mut [];
    }
    unsafe { std::slice::from_raw_parts_mut(b.mData.cast::<f32>(), b.mDataByteSize as usize / 4) }
}

unsafe extern "C-unwind" fn trampoline<S: IoHandler>(
    _device: AudioObjectID,
    _now: NonNull<AudioTimeStamp>,
    input: NonNull<AudioBufferList>,
    _input_time: NonNull<AudioTimeStamp>,
    output: NonNull<AudioBufferList>,
    _output_time: NonNull<AudioTimeStamp>,
    client: *mut c_void,
) -> i32 {
    if client.is_null() {
        return 0;
    }
    let state = &*(client as *const S);
    // Không để panic đi qua biên FFI vào luồng âm thanh của hệ thống.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        state.process(buffers(input), buffers(output));
    }));
    0
}

/// IOProc đã đăng ký và đang chạy trên một thiết bị; drop thì dừng và gỡ.
pub struct IoProc<S: IoHandler> {
    device: AudioObjectID,
    id: AudioDeviceIOProcID,
    started: bool,
    state: Box<S>,
}

impl<S: IoHandler> IoProc<S> {
    /// Đăng ký IOProc. `input_on`: các luồng vào được bật (None = giữ mặc định: bật hết).
    pub fn start(device: AudioObjectID, state: S, input_on: Option<&[bool]>) -> Result<IoProc<S>> {
        let state = Box::new(state);
        let mut id: AudioDeviceIOProcID = None;
        let client = (&*state as *const S).cast_mut().cast::<c_void>();
        let st = unsafe { AudioDeviceCreateIOProcID(device, Some(trampoline::<S>), client, NonNull::from(&mut id)) };
        sys::check(st, || format!("tạo IOProc trên #{device}"))?;
        let mut io = IoProc { device, id, started: false, state };
        if let Some(on) = input_on {
            // Không tắt được luồng vào thì vẫn chạy (chỉ là micro của thiết bị con có thể bị mở).
            if let Err(e) = io.set_input_usage(on) {
                eprintln!("coreaudio: tắt luồng vào không cần trên #{device}: {e}");
            }
        }
        let st = unsafe { AudioDeviceStart(device, io.id) };
        sys::check(st, || format!("chạy IOProc trên #{device}"))?;
        io.started = true;
        Ok(io)
    }

    /// Tắt các luồng vào không cần (VD: micro của tai nghe Bluetooth / USB trong aggregate),
    /// để không mở micro (tránh chỉ báo micro và AirPods tụt xuống chế độ HFP chất lượng thấp).
    fn set_input_usage(&mut self, on: &[bool]) -> Result<()> {
        let Some(f) = self.id else { return Ok(()) };
        let n = on.len();
        let arr = offset_of!(AudioHardwareIOProcStreamUsage, mStreamIsOn);
        let mut bytes = vec![0u8; (arr + 4 * n).max(size_of::<AudioHardwareIOProcStreamUsage>())];
        unsafe {
            let p = bytes.as_mut_ptr();
            (p.add(offset_of!(AudioHardwareIOProcStreamUsage, mIOProc)) as *mut *mut c_void)
                .write_unaligned(f as *const () as *mut c_void);
            (p.add(offset_of!(AudioHardwareIOProcStreamUsage, mNumberStreams)) as *mut u32)
                .write_unaligned(n as u32);
            for (i, &b) in on.iter().enumerate() {
                (p.add(arr + 4 * i) as *mut u32).write_unaligned(b as u32);
            }
        }
        let a = sys::addr(kAudioDevicePropertyIOProcStreamUsage, kAudioObjectPropertyScopeInput, kAudioObjectPropertyElementMain);
        sys::set_bytes(self.device, &a, &bytes)
    }

    pub fn state(&self) -> &S {
        &self.state
    }
}

impl<S: IoHandler> Drop for IoProc<S> {
    fn drop(&mut self) {
        unsafe {
            if self.started {
                AudioDeviceStop(self.device, self.id);
            }
            // Sau khi gỡ, Core Audio không gọi IOProc nữa, nên `state` giải phóng an toàn.
            AudioDeviceDestroyIOProcID(self.device, self.id);
        }
    }
}

// ---------------------------------------------------------------------------
// Phát lại: tap -> các thiết bị đích
// ---------------------------------------------------------------------------

/// Chép tap ra các thiết bị đích của aggregate.
pub struct PlayThrough {
    /// Vị trí buffer của tap trong danh sách luồng vào (sau các luồng vào của thiết bị con).
    tap_index: usize,
    /// Số luồng ra của từng thiết bị đích, theo thứ tự trong aggregate.
    out_groups: Vec<usize>,
    /// Hệ số âm lượng đích (bit của f32), đổi từ luồng điều khiển.
    gain: AtomicU32,
    /// Hệ số đã áp ở cuối chu kỳ trước (chỉ luồng âm thanh đọc / ghi): chuyển dần tới `gain`.
    applied: AtomicU32,
}

impl IoHandler for PlayThrough {
    fn process(&self, input: &[AudioBuffer], output: &mut [AudioBuffer]) {
        let gain = f32::from_bits(self.gain.load(Ordering::Relaxed));
        let from = f32::from_bits(self.applied.swap(gain.to_bits(), Ordering::Relaxed));
        let (src, in_ch) = match input.get(self.tap_index).or_else(|| input.last()) {
            Some(b) => (samples(b), b.mNumberChannels as usize),
            None => (&[][..], 0),
        };
        let mut i = 0;
        for &n in &self.out_groups {
            let end = (i + n).min(output.len());
            let group = &mut output[i..end];
            let dev_channels: usize = group.iter().map(|b| b.mNumberChannels as usize).sum();
            let mut offset = 0;
            for b in group.iter_mut() {
                let ch = b.mNumberChannels as usize;
                write_buffer_ramp(src, in_ch, samples_mut(b), ch, offset, dev_channels, from, gain);
                offset += ch;
            }
            i = end;
        }
        // Luồng ra không thuộc nhóm nào (không nên có): để im lặng.
        for b in output.iter_mut().skip(i) {
            samples_mut(b).fill(0.0);
        }
    }
}

/// Một ứng dụng đang được chuyển: tap tắt tiếng bản gốc + aggregate + IOProc.
/// Thứ tự trường = thứ tự drop: dừng IOProc trước, rồi aggregate, cuối cùng tap.
pub struct Route {
    _io: IoProc<PlayThrough>,
    _aggregate: Aggregate,
    _tap: ProcessTap,
    /// UID các thiết bị đích.
    pub targets: Vec<String>,
    /// Index hiện cho luồng: id thiết bị thật, hoặc index ảo của thiết bị gộp.
    pub device_index: u32,
}

impl Route {
    /// `targets`: (AudioObjectID, UID) các thiết bị đích, thiết bị đầu làm đồng hồ chính.
    /// `gain`: hệ số âm lượng ban đầu của ứng dụng (1.0 = giữ nguyên).
    pub fn new(
        process: AudioObjectID,
        label: &str,
        targets: &[(AudioObjectID, String)],
        device_index: u32,
        gain: f32,
    ) -> Result<Route> {
        let tap = ProcessTap::new(process, true, &format!("Switch Sound: {label}"))?;
        let uids: Vec<String> = targets.iter().map(|(_, u)| u.clone()).collect();
        let aggregate = Aggregate::new(&format!("Switch Sound: {label}"), tap.uid(), &uids)?;
        let sub_inputs: usize = targets.iter().map(|(id, _)| stream_count(*id, false)).sum();
        let total_inputs = stream_count(aggregate.id(), false);
        if total_inputs <= sub_inputs {
            return Err(Error::Failed(format!("aggregate #{} không có luồng vào của tap", aggregate.id())));
        }
        let state = PlayThrough {
            tap_index: sub_inputs,
            out_groups: targets.iter().map(|(id, _)| stream_count(*id, true)).collect(),
            gain: AtomicU32::new(gain.to_bits()),
            applied: AtomicU32::new(gain.to_bits()),
        };
        // Chỉ bật luồng vào của tap, tắt micro của các thiết bị con.
        let on: Vec<bool> = (0..total_inputs).map(|i| i >= sub_inputs).collect();
        let io = IoProc::start(aggregate.id(), state, Some(&on))?;
        Ok(Route { _io: io, _aggregate: aggregate, _tap: tap, targets: uids, device_index })
    }

    /// Đổi hệ số âm lượng; có hiệu lực từ chu kỳ âm thanh kế tiếp, không tạo lại tap.
    pub fn set_gain(&self, gain: f32) {
        self._io.state().gain.store(gain.to_bits(), Ordering::Relaxed);
    }
}

// ---------------------------------------------------------------------------
// Thu âm cho phụ đề
// ---------------------------------------------------------------------------

/// Giới hạn bộ đệm khi phía đọc chậm: 10 giây ở 48 kHz.
const CAPTURE_MAX: usize = 48_000 * 10;

pub struct CaptureState {
    tap_index: usize,
    buf: Mutex<Vec<f32>>,
}

impl IoHandler for CaptureState {
    fn process(&self, input: &[AudioBuffer], output: &mut [AudioBuffer]) {
        for b in output.iter_mut() {
            samples_mut(b).fill(0.0);
        }
        let Some(b) = input.get(self.tap_index).or_else(|| input.last()) else { return };
        // Không chờ khoá trên luồng thời gian thực: phía đọc đang giữ khoá thì bỏ chu kỳ này.
        let Ok(mut buf) = self.buf.try_lock() else { return };
        if buf.len() < CAPTURE_MAX {
            downmix_into(samples(b), b.mNumberChannels as usize, &mut buf);
        }
    }
}

/// Thu âm một ứng dụng (tap không tắt tiếng), mono, ở tần số của aggregate.
pub struct TapCapture {
    io: IoProc<CaptureState>,
    aggregate: Aggregate,
    _tap: ProcessTap,
}

impl TapCapture {
    pub fn start(process: AudioObjectID) -> Result<TapCapture> {
        let tap = ProcessTap::new(process, false, "Switch Sound – caption")?;
        // Aggregate cần một thiết bị thật làm đồng hồ: lấy thiết bị phát mặc định
        // (IOProc chỉ ghi im lặng vào đó nên không ảnh hưởng âm thanh đang phát).
        let default: AudioObjectID = sys::get(sys::SYSTEM, &sys::global(kAudioHardwarePropertyDefaultOutputDevice))?;
        let uid = sys::get_string(default, &sys::global(objc2_core_audio::kAudioDevicePropertyDeviceUID))?;
        let aggregate = Aggregate::new("Switch Sound – caption", tap.uid(), &[uid])?;
        let sub_inputs = stream_count(default, false);
        let total_inputs = stream_count(aggregate.id(), false);
        let on: Vec<bool> = (0..total_inputs).map(|i| i >= sub_inputs).collect();
        let state = CaptureState { tap_index: sub_inputs, buf: Mutex::new(Vec::with_capacity(CAPTURE_MAX)) };
        let io = IoProc::start(aggregate.id(), state, Some(&on))?;
        Ok(TapCapture { io, aggregate, _tap: tap })
    }

    /// Tần số lấy mẫu của dữ liệu trả về.
    pub fn sample_rate(&self) -> f64 {
        self.aggregate.sample_rate()
    }

    /// Lấy hết mẫu (mono) đã thu, nối vào `out`.
    pub fn take(&self, out: &mut Vec<f32>) {
        let mut b = self.io.state().buf.lock().unwrap_or_else(|e| e.into_inner());
        out.extend(b.drain(..));
    }
}

/// Tiến trình (process object) còn trong danh sách của Core Audio không.
pub fn process_alive(process: AudioObjectID) -> bool {
    sys::get_vec::<AudioObjectID>(sys::SYSTEM, &sys::global(kAudioHardwarePropertyProcessObjectList))
        .map(|v| v.contains(&process))
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Sổ đăng ký dùng chung trong tiến trình
// ---------------------------------------------------------------------------

/// Thiết bị gộp ảo (nhiều thiết bị) do `load_module("module-combine-sink")` tạo.
pub struct Combo {
    pub index: u32,
    pub name: String,
    pub description: String,
    pub members: Vec<String>,
}

/// Trạng thái định tuyến dùng chung cho mọi `CoreAudioBackend` trong tiến trình
/// (app có luồng watcher và worker, mỗi luồng một backend).
pub struct Registry {
    /// process object -> route.
    pub routes: Vec<(AudioObjectID, Route)>,
    /// process object -> âm lượng / tắt tiếng phần mềm (chỉ giữ mức khác mặc định).
    /// Tách khỏi route để giữ nguyên khi đổi thiết bị.
    pub levels: Vec<(AudioObjectID, Level)>,
    pub combos: Vec<Combo>,
    pub next_combo: u32,
    /// Số backend đang mở; về 0 thì gỡ mọi route.
    pub users: usize,
}

pub static REGISTRY: Mutex<Registry> =
    Mutex::new(Registry { routes: Vec::new(), levels: Vec::new(), combos: Vec::new(), next_combo: 0, users: 0 });

pub fn registry() -> std::sync::MutexGuard<'static, Registry> {
    REGISTRY.lock().unwrap_or_else(|e| e.into_inner())
}

impl Registry {
    pub fn route(&self, process: AudioObjectID) -> Option<&Route> {
        self.routes.iter().find(|(p, _)| *p == process).map(|(_, r)| r)
    }

    /// Mức âm lượng phần mềm của ứng dụng (mặc định 100%, không tắt tiếng).
    pub fn level(&self, process: AudioObjectID) -> Level {
        self.levels.iter().find(|(p, _)| *p == process).map(|(_, l)| *l).unwrap_or_default()
    }

    pub fn set_level(&mut self, process: AudioObjectID, level: Level) {
        self.levels.retain(|(p, _)| *p != process);
        if !level.is_default() {
            self.levels.push((process, level));
        }
    }

    /// Gỡ route (bản gốc bật tiếng lại). Trả về route đã gỡ để drop ngoài khoá nếu muốn.
    pub fn take_route(&mut self, process: AudioObjectID) -> Option<Route> {
        let i = self.routes.iter().position(|(p, _)| *p == process)?;
        Some(self.routes.swap_remove(i).1)
    }
}
