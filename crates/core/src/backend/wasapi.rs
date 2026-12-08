//! Backend Windows: WASAPI / Core Audio (Windows 10 1803+).
//!
//! - Thiết bị phát: endpoint render đang hoạt động (`IMMDeviceEnumerator`), âm lượng / tắt
//!   tiếng qua `IAudioEndpointVolume`. `Device::name` là id endpoint
//!   (`{0.0.0.00000000}.{guid}`), ổn định qua các lần khởi động nên dùng được trong quy tắc.
//! - Luồng: phiên âm thanh (`IAudioSessionManager2` -> `IAudioSessionControl2`) của mọi
//!   endpoint, âm lượng / tắt tiếng qua `ISimpleAudioVolume`. Phiên của cùng một app trên
//!   nhiều thiết bị được ghép lại thành một luồng (xem [`super::wasapi_util::group_sessions`]).
//! - Đặt thiết bị mặc định: `IPolicyConfig` — **API không công khai** (EarTrumpet,
//!   SoundSwitch, AudioDeviceCmdlets cùng dùng), có từ Windows 7 tới nay nhưng Microsoft
//!   không cam kết giữ nguyên.
//! - Chuyển một app sang thiết bị khác: `IAudioPolicyConfigFactory` (activation factory
//!   `Windows.Media.Internal.AudioPolicyConfig`) — **API nội bộ không công khai**, chính là
//!   cái trang Cài đặt > Âm thanh > "App volume and device preferences" dùng. IID đã đổi một
//!   lần (Windows 10 21H2 / build 21390); bản Windows sau có thể đổi tiếp, khi đó
//!   `move_stream` báo lỗi rõ ràng chứ không làm hỏng gì.
//! - Sự kiện: hỏi lại trạng thái mỗi 500 ms và so sánh (không dùng `IMMNotificationClient`
//!   để khỏi phải viết đối tượng COM gọi ngược từ luồng khác).
//!
//! - Nhiều thiết bị: `routing::ensure_combo` gọi `load_module("module-combine-sink", ..)`;
//!   backend này giả lập module đó bằng một "thiết bị gộp" ảo (index từ [`COMBO_INDEX_BASE`],
//!   như backend macOS). Chuyển luồng vào thiết bị gộp = thu ứng dụng bằng process loopback rồi
//!   phát lại ra từng thiết bị, bản gốc chuyển sang nơi đỗ (VB-Cable) — xem
//!   [`super::wasapi_route`]. Route sống trong tiến trình đang chạy; tiến trình thoát thì ứng
//!   dụng về lại thiết bị cũ.
//!
//! Không có trên Windows: trạng thái jack, đổi cổng.
//! Thu âm từng ứng dụng cho phụ đề nằm ở `switch-sound-caption` (process loopback).

use std::ffi::c_void;
use std::marker::PhantomData;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{Interface, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Devices::FunctionDiscovery::{PKEY_Device_EnumeratorName, PKEY_Device_FriendlyName};
use windows::Win32::Foundation::{CloseHandle, PROPERTYKEY, RPC_E_CHANGED_MODE, S_OK};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    eConsole, eMultimedia, eRender, AudioSessionStateActive, AudioSessionStateExpired,
    IAudioSessionControl2, IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator,
    ISimpleAudioVolume, MMDeviceEnumerator, DEVICE_STATE_ACTIVE, PKEY_AudioEndpoint_FormFactor,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED, STGM_READ,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::System::WinRT::RoGetActivationFactory;

use super::coreaudio_util::{ComboArgs, COMBO_INDEX_BASE};
use super::wasapi_mix::{self as mix, EndpointInfo};
use super::wasapi_route::Route;
use super::wasapi_util::{self as util, IdMap, SessionRef};
use super::{AudioBackend, Caps};
use crate::error::{Error, Result};
use crate::model::{Device, DeviceKind, Port, PortKind, Stream};

/// Khoảng hỏi lại trạng thái khi chờ thay đổi.
const POLL: Duration = Duration::from_millis(500);
/// Bỏ index của thiết bị / luồng không gặp lại sau ngần này.
const KEEP_IDS: Duration = Duration::from_secs(30 * 60);
/// Tên cổng giả cho endpoint tai nghe cắm dây (để giao diện hiện "Tai nghe dây").
const HEADPHONE_PORT: &str = "headphones";
/// Luồng đang phát ra nhiều thiết bị mà vắng khỏi danh sách quá ngần này (ứng dụng đã tắt) thì gỡ route.
const ROUTE_GRACE: Duration = Duration::from_secs(5);
/// Biến môi trường chỉ định nơi đỗ bản gốc (id endpoint hoặc một phần tên), xem [`mix::pick_park`].
const PARK_ENV: &str = "SWITCH_SOUND_PARK_DEVICE";

/// Thiết bị gộp ảo (giả lập `module-combine-sink`).
struct Combo {
    index: u32,
    name: String,
    description: String,
    /// Id endpoint các thiết bị thành viên.
    members: Vec<String>,
}

/// Bảng index dùng chung cho mọi kết nối backend trong tiến trình (watcher, worker,
/// phụ đề... mỗi luồng một kết nối nhưng phải hiểu cùng một index), cùng các thiết bị gộp
/// và route đang chạy.
struct Registry {
    devices: IdMap,
    streams: IdMap,
    combos: Vec<Combo>,
    next_combo: u32,
    routes: Vec<Route>,
    /// Số kết nối backend đang mở; kết nối cuối đóng thì gỡ mọi route.
    users: usize,
}

impl Registry {
    fn take_route(&mut self, stream: u32) -> Option<Route> {
        let i = self.routes.iter().position(|r| r.stream == stream)?;
        Some(self.routes.swap_remove(i))
    }

    /// (index luồng, index thiết bị gộp) của các luồng đang phát ra nhiều thiết bị.
    fn routed(&self) -> Vec<(u32, u32)> {
        self.routes.iter().map(|r| (r.stream, r.device_index)).collect()
    }
}

fn registry() -> std::sync::MutexGuard<'static, Registry> {
    static R: OnceLock<Mutex<Registry>> = OnceLock::new();
    R.get_or_init(|| {
        Mutex::new(Registry {
            devices: IdMap::new(),
            streams: IdMap::new(),
            combos: Vec::new(),
            next_combo: 0,
            routes: Vec::new(),
            users: 0,
        })
    })
    .lock()
    .unwrap_or_else(|e| e.into_inner())
}

pub(super) fn win_err(what: &str, e: windows::core::Error) -> Error {
    Error::Failed(format!("{what}: {e}"))
}

/// Khởi tạo COM cho luồng hiện tại (MTA), huỷ khi drop.
///
/// Luồng đã là STA (VD: luồng giao diện của winit gọi `OleInitialize`) thì
/// `CoInitializeEx` trả về `RPC_E_CHANGED_MODE`: COM vẫn dùng được, chỉ không được gọi
/// `CoUninitialize` tương ứng.
pub(super) struct ComGuard {
    uninit: bool,
    /// COM gắn với luồng: không cho chuyển sang luồng khác.
    _not_send: PhantomData<*const ()>,
}

impl ComGuard {
    pub(super) fn init() -> Result<Self> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Ok(Self { uninit: true, _not_send: PhantomData })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self { uninit: false, _not_send: PhantomData })
        } else {
            Err(Error::Connect(format!("CoInitializeEx: {}", hr.message())))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.uninit {
            unsafe { CoUninitialize() };
        }
    }
}

/// Chuỗi do COM cấp phát (`CoTaskMemAlloc`) -> `String`, rồi giải phóng.
unsafe fn take_pwstr(p: PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    let s = unsafe { p.to_string() }.unwrap_or_default();
    unsafe { CoTaskMemFree(Some(p.0 as *const c_void)) };
    s
}

/// Đường dẫn exe của tiến trình (None nếu không đọc được, VD: tiến trình hệ thống).
fn process_image(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        r.ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

// ---------------------------------------------------------------------------
// Giao diện COM không công khai
// ---------------------------------------------------------------------------

mod ffi {
    #![allow(non_snake_case, non_camel_case_types, dead_code, clippy::missing_safety_doc)]

    use std::ffi::c_void;

    use windows::core::{GUID, HRESULT, PCWSTR};
    use windows::Win32::Media::Audio::{EDataFlow, ERole};

    /// CLSID `PolicyConfigClient` (lớp COM hiện thực `IPolicyConfig`).
    pub const CLSID_POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

    /// `IPolicyConfig` (Windows 7 trở đi, không công khai). Chỉ gọi `SetDefaultEndpoint`;
    /// các hàm trước nó khai báo để đúng thứ tự trong vtable, kiểu tham số không quan trọng.
    #[windows_core::interface("f8679f50-850a-41cf-9c72-430f290290c8")]
    pub unsafe trait IPolicyConfig: windows_core::IUnknown {
        fn GetMixFormat(&self, device: PCWSTR, format: *mut *mut c_void) -> HRESULT;
        fn GetDeviceFormat(&self, device: PCWSTR, default: i32, format: *mut *mut c_void) -> HRESULT;
        fn ResetDeviceFormat(&self, device: PCWSTR) -> HRESULT;
        fn SetDeviceFormat(&self, device: PCWSTR, endpoint: *mut c_void, mix: *mut c_void) -> HRESULT;
        fn GetProcessingPeriod(&self, device: PCWSTR, default: i32, def: *mut i64, min: *mut i64) -> HRESULT;
        fn SetProcessingPeriod(&self, device: PCWSTR, period: *mut i64) -> HRESULT;
        fn GetShareMode(&self, device: PCWSTR, mode: *mut c_void) -> HRESULT;
        fn SetShareMode(&self, device: PCWSTR, mode: *mut c_void) -> HRESULT;
        fn GetPropertyValue(&self, device: PCWSTR, fx: i32, key: *const c_void, value: *mut c_void) -> HRESULT;
        fn SetPropertyValue(&self, device: PCWSTR, fx: i32, key: *const c_void, value: *mut c_void) -> HRESULT;
        pub fn SetDefaultEndpoint(&self, device: PCWSTR, role: ERole) -> HRESULT;
        fn SetEndpointVisibility(&self, device: PCWSTR, visible: i32) -> HRESULT;
    }

    /// `IAudioPolicyConfigFactory` (Windows 10 1803+, không công khai; bố cục vtable theo
    /// EarTrumpet). Kế thừa `IInspectable`: ba hàm đầu là của `IInspectable`; 19 hàm tiếp
    /// theo không dùng. Hai bản Windows dùng hai IID khác nhau nhưng cùng bố cục.
    macro_rules! policy_factory {
        ($name:ident, $iid:tt) => {
            #[windows_core::interface($iid)]
            pub unsafe trait $name: windows_core::IUnknown {
                fn GetIids(&self, count: *mut u32, iids: *mut *mut GUID) -> HRESULT;
                fn GetRuntimeClassName(&self, name: *mut *mut c_void) -> HRESULT;
                fn GetTrustLevel(&self, level: *mut i32) -> HRESULT;
                fn add_CtxVolumeChange(&self) -> HRESULT;
                fn remove_CtxVolumeChanged(&self) -> HRESULT;
                fn add_RingerVibrateStateChanged(&self) -> HRESULT;
                fn remove_RingerVibrateStateChange(&self) -> HRESULT;
                fn SetVolumeGroupGainForId(&self) -> HRESULT;
                fn GetVolumeGroupGainForId(&self) -> HRESULT;
                fn GetActiveVolumeGroupForEndpointId(&self) -> HRESULT;
                fn GetVolumeGroupsForEndpoint(&self) -> HRESULT;
                fn GetCurrentVolumeContext(&self) -> HRESULT;
                fn SetVolumeGroupMuteForId(&self) -> HRESULT;
                fn GetVolumeGroupMuteForId(&self) -> HRESULT;
                fn SetRingerVibrateState(&self) -> HRESULT;
                fn GetRingerVibrateState(&self) -> HRESULT;
                fn SetPreferredChatApplication(&self) -> HRESULT;
                fn ResetPreferredChatApplication(&self) -> HRESULT;
                fn GetPreferredChatApplication(&self) -> HRESULT;
                fn GetCurrentChatApplications(&self) -> HRESULT;
                fn add_ChatContextChanged(&self) -> HRESULT;
                fn remove_ChatContextChanged(&self) -> HRESULT;
                /// `device_id`: HSTRING (đường dẫn giao diện thiết bị), null = bỏ thiết bị riêng.
                pub fn SetPersistedDefaultAudioEndpoint(&self, pid: u32, flow: EDataFlow, role: ERole, device_id: *mut c_void) -> HRESULT;
                pub fn GetPersistedDefaultAudioEndpoint(&self, pid: u32, flow: EDataFlow, role: ERole, device_id: *mut *mut c_void) -> HRESULT;
                fn ClearAllPersistedApplicationDefaultEndpoints(&self) -> HRESULT;
            }
        };
    }

    // Windows 10 21H2 (build 21390) trở đi, gồm Windows 11.
    policy_factory!(IAudioPolicyConfigFactory, "ab3d4648-e242-459f-b02f-541c70306324");
    // Windows 10 1803 – 21H1.
    policy_factory!(IAudioPolicyConfigFactoryLegacy, "2a59116d-6c4f-45e0-a74f-707e3fef9258");
}

/// Tên lớp WinRT nội bộ cấp `IAudioPolicyConfigFactory`.
const AUDIO_POLICY_CONFIG: &str = "Windows.Media.Internal.AudioPolicyConfig";

pub(super) enum PolicyFactory {
    Current(ffi::IAudioPolicyConfigFactory),
    Legacy(ffi::IAudioPolicyConfigFactoryLegacy),
}

impl PolicyFactory {
    pub(super) fn get() -> Result<Self> {
        let class = HSTRING::from(AUDIO_POLICY_CONFIG);
        unsafe {
            if let Ok(f) = RoGetActivationFactory::<ffi::IAudioPolicyConfigFactory>(&class) {
                return Ok(Self::Current(f));
            }
            RoGetActivationFactory::<ffi::IAudioPolicyConfigFactoryLegacy>(&class)
                .map(Self::Legacy)
                .map_err(|e| {
                    win_err(&crate::t!("không có API chuyển thiết bị cho từng ứng dụng (cần Windows 10 1803+)"), e)
                })
        }
    }

    /// Đặt thiết bị phát riêng cho tiến trình `pid` (vai trò console + multimedia).
    pub(super) fn set(&self, pid: u32, device_interface_path: &str) -> Result<()> {
        let id = HSTRING::from(device_interface_path);
        // HSTRING là một con trỏ: truyền giá trị thô, `id` vẫn giữ quyền sở hữu và tự giải phóng.
        let raw: *mut c_void = unsafe { std::mem::transmute_copy(&id) };
        self.set_raw(pid, raw)
    }

    /// Bỏ thiết bị riêng của tiến trình `pid` (về theo thiết bị mặc định).
    pub(super) fn clear(&self, pid: u32) -> Result<()> {
        self.set_raw(pid, std::ptr::null_mut())
    }

    /// Thiết bị riêng đang đặt cho tiến trình `pid` (đường dẫn giao diện), `None` = theo mặc định.
    pub(super) fn persisted(&self, pid: u32) -> Result<Option<String>> {
        let mut raw: *mut c_void = std::ptr::null_mut();
        let hr = unsafe {
            match self {
                Self::Current(f) => f.GetPersistedDefaultAudioEndpoint(pid, eRender, eConsole, &mut raw),
                Self::Legacy(f) => f.GetPersistedDefaultAudioEndpoint(pid, eRender, eConsole, &mut raw),
            }
        };
        hr.ok().map_err(|e| win_err("GetPersistedDefaultAudioEndpoint", e))?;
        if raw.is_null() {
            return Ok(None);
        }
        // Nhận quyền sở hữu HSTRING do hàm cấp, giải phóng khi `h` drop.
        let h: HSTRING = unsafe { std::mem::transmute::<*mut c_void, HSTRING>(raw) };
        Ok(Some(h.to_string()).filter(|s| !s.is_empty()))
    }

    fn set_raw(&self, pid: u32, raw: *mut c_void) -> Result<()> {
        for role in [eConsole, eMultimedia] {
            let hr = unsafe {
                match self {
                    Self::Current(f) => f.SetPersistedDefaultAudioEndpoint(pid, eRender, role, raw),
                    Self::Legacy(f) => f.SetPersistedDefaultAudioEndpoint(pid, eRender, role, raw),
                }
            };
            hr.ok().map_err(|e| win_err("SetPersistedDefaultAudioEndpoint", e))?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Đọc trạng thái
// ---------------------------------------------------------------------------

struct Endpoint {
    index: u32,
    id: String,
    device: IMMDevice,
}

struct Session {
    endpoint: u32,
    instance: String,
    pid: u32,
    display: String,
    active: bool,
    volume: ISimpleAudioVolume,
}

/// Một lần chụp toàn bộ thiết bị + phiên.
struct Snapshot {
    endpoints: Vec<Endpoint>,
    sessions: Vec<Session>,
    groups: Vec<util::Group>,
    /// Index luồng của từng nhóm (cùng thứ tự với `groups`).
    stream_index: Vec<u32>,
}

impl Snapshot {
    fn group_of(&self, stream: u32) -> Option<&util::Group> {
        self.stream_index.iter().position(|&i| i == stream).map(|p| &self.groups[p])
    }
}

fn read_string(store: &windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore, key: &PROPERTYKEY) -> String {
    unsafe { store.GetValue(key) }.map(|v| v.to_string()).unwrap_or_default()
}

fn read_u32(store: &windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore, key: &PROPERTYKEY) -> Option<u32> {
    let v = unsafe { store.GetValue(key) }.ok()?;
    if v.is_empty() {
        return None;
    }
    u32::try_from(&v).ok()
}

pub struct WasapiBackend {
    // Thứ tự khai báo = thứ tự drop: mọi đối tượng COM phải được thả trước `CoUninitialize`.
    enumerator: IMMDeviceEnumerator,
    policy: Option<PolicyFactory>,
    /// Chữ ký trạng thái lần trước (cho `wait_for_change`).
    last: Option<String>,
    _com: ComGuard,
}

impl WasapiBackend {
    fn endpoints(&self) -> Result<Vec<Endpoint>> {
        let now = Instant::now();
        let mut out = Vec::new();
        unsafe {
            let coll = self
                .enumerator
                .EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
                .map_err(|e| win_err("EnumAudioEndpoints", e))?;
            let n = coll.GetCount().map_err(|e| win_err("IMMDeviceCollection", e))?;
            for i in 0..n {
                let Ok(device) = coll.Item(i) else { continue };
                let Ok(id) = device.GetId().map(|p| take_pwstr(p)) else { continue };
                out.push(Endpoint { index: 0, id, device });
            }
        }
        let mut reg = registry();
        for e in &mut out {
            e.index = reg.devices.index_of(&e.id, now);
        }
        reg.devices.prune(KEEP_IDS, now);
        drop(reg);
        out.sort_by_key(|e| e.index);
        Ok(out)
    }

    fn sessions_of(ep: &Endpoint, out: &mut Vec<Session>) {
        let mut read = || -> windows::core::Result<()> {
            unsafe {
                let mgr: IAudioSessionManager2 = ep.device.Activate(CLSCTX_ALL, None)?;
                let list = mgr.GetSessionEnumerator()?;
                for i in 0..list.GetCount()? {
                    let Ok(ctl) = list.GetSession(i) else { continue };
                    let Ok(ctl2) = ctl.cast::<IAudioSessionControl2>() else { continue };
                    // Âm thanh hệ thống (tiếng báo của Windows): không phải ứng dụng.
                    if ctl2.IsSystemSoundsSession() == S_OK {
                        continue;
                    }
                    let Ok(state) = ctl2.GetState() else { continue };
                    if state == AudioSessionStateExpired {
                        continue;
                    }
                    let Ok(instance) = ctl2.GetSessionInstanceIdentifier().map(|p| take_pwstr(p)) else {
                        continue;
                    };
                    let Ok(volume) = ctl.cast::<ISimpleAudioVolume>() else { continue };
                    // Phiên gồm nhiều tiến trình: AUDCLNT_S_NO_SINGLE_PROCESS, pid không dùng được.
                    let pid = ctl2.GetProcessId().unwrap_or(0);
                    if pid == std::process::id() {
                        continue; // bản sao do chính Switch Sound phát (wasapi_route)
                    }
                    out.push(Session {
                        endpoint: ep.index,
                        instance,
                        pid,
                        display: ctl2.GetDisplayName().map(|p| take_pwstr(p)).unwrap_or_default(),
                        active: state == AudioSessionStateActive,
                        volume,
                    });
                }
            }
            Ok(())
        };
        // Một thiết bị lỗi (VD: vừa rút ra) không làm hỏng cả danh sách.
        if let Err(e) = read() {
            if std::env::var_os("SWITCH_SOUND_DEBUG").is_some() {
                eprintln!("wasapi: đọc phiên của {}: {e}", ep.id);
            }
        }
    }

    fn snapshot(&self) -> Result<Snapshot> {
        let endpoints = self.endpoints()?;
        let mut sessions = Vec::new();
        for ep in &endpoints {
            Self::sessions_of(ep, &mut sessions);
        }
        let refs: Vec<SessionRef> = sessions
            .iter()
            .map(|s| SessionRef { instance: &s.instance, device: s.endpoint, active: s.active })
            .collect();
        let groups = util::group_sessions(&refs);
        let now = Instant::now();
        let mut reg = registry();
        let stream_index: Vec<u32> = groups.iter().map(|g| reg.streams.index_of(&g.key, now)).collect();
        reg.streams.prune(KEEP_IDS, now);
        // Gỡ route của ứng dụng đã tắt (vắng quá ROUTE_GRACE) hoặc đã dừng (mất hết thiết bị...).
        let mut dead = Vec::new();
        let mut i = 0;
        while i < reg.routes.len() {
            let r = &mut reg.routes[i];
            if stream_index.contains(&r.stream) {
                r.last_seen = now;
            }
            if !r.alive() || now.saturating_duration_since(r.last_seen) > ROUTE_GRACE {
                dead.push(reg.routes.swap_remove(i));
            } else {
                i += 1;
            }
        }
        drop(reg);
        drop(dead); // dừng luồng làm việc ngoài khoá
        Ok(Snapshot { endpoints, sessions, groups, stream_index })
    }

    fn default_id(&self) -> Option<String> {
        unsafe {
            let d = self.enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
            d.GetId().ok().map(|p| take_pwstr(p))
        }
    }

    fn device_by_id(&self, id: &str) -> Result<IMMDevice> {
        let h = HSTRING::from(id);
        unsafe { self.enumerator.GetDevice(PCWSTR(h.as_ptr())) }
            .map_err(|_| Error::DeviceNotFound(id.to_string()))
    }

    fn device_by_index(&self, index: u32) -> Result<(String, IMMDevice)> {
        let id = registry()
            .devices
            .key_of(index)
            .map(str::to_string)
            .ok_or_else(|| Error::DeviceNotFound(format!("#{index}")))?;
        let dev = self.device_by_id(&id)?;
        Ok((id, dev))
    }

    fn endpoint_volume(dev: &IMMDevice) -> Result<IAudioEndpointVolume> {
        unsafe { dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) }
            .map_err(|e| win_err("IAudioEndpointVolume", e))
    }

    fn device_from(ep: &Endpoint, default: Option<&str>, running: bool) -> Device {
        let (friendly, enumerator, form) = match unsafe { ep.device.OpenPropertyStore(STGM_READ) } {
            Ok(store) => (
                read_string(&store, &PKEY_Device_FriendlyName),
                read_string(&store, &PKEY_Device_EnumeratorName),
                read_u32(&store, &PKEY_AudioEndpoint_FormFactor),
            ),
            Err(_) => (String::new(), String::new(), None),
        };
        let (kind, headphones) = util::classify_endpoint(&friendly, &enumerator, form);
        let (volume_percent, muted, channels) = match Self::endpoint_volume(&ep.device) {
            Ok(v) => unsafe {
                (
                    v.GetMasterVolumeLevelScalar().map(util::scalar_to_percent).unwrap_or(100),
                    v.GetMute().map(|b| b.as_bool()).unwrap_or(false),
                    v.GetChannelCount().unwrap_or(2).min(u8::MAX as u32) as u8,
                )
            },
            Err(_) => (100, false, 2),
        };
        let (ports, active_port) = if headphones {
            let p = Port {
                name: HEADPHONE_PORT.into(),
                description: friendly.clone(),
                kind: PortKind::Headphones,
                plugged: Some(true),
            };
            (vec![p], Some(HEADPHONE_PORT.to_string()))
        } else {
            (Vec::new(), None)
        };
        Device {
            index: ep.index,
            name: ep.id.clone(),
            description: if friendly.is_empty() { ep.id.clone() } else { friendly },
            kind,
            is_default: default == Some(ep.id.as_str()),
            running,
            volume_percent,
            muted,
            channels,
            // Không có "nguồn monitor" như PulseAudio; phụ đề thu theo tiến trình.
            monitor_source: ep.id.clone(),
            ports,
            active_port,
            owner_module: None,
            combo_members: Vec::new(),
        }
    }

    fn devices_from(&self, snap: &Snapshot) -> Vec<Device> {
        let default = self.default_id();
        let mut v: Vec<Device> = snap
            .endpoints
            .iter()
            .map(|ep| {
                let running = snap.sessions.iter().any(|s| s.endpoint == ep.index && s.active);
                Self::device_from(ep, default.as_deref(), running)
            })
            .collect();
        v.extend(registry().combos.iter().map(combo_device));
        v.sort_by_key(|d| d.index);
        v
    }

    fn streams_from(snap: &Snapshot) -> Vec<Stream> {
        let routed = registry().routed();
        let mut v: Vec<Stream> = snap
            .groups
            .iter()
            .zip(&snap.stream_index)
            .map(|(g, &index)| {
                let s = &snap.sessions[g.rep];
                let exe = process_image(s.pid);
                let (volume_percent, muted) = unsafe {
                    (
                        s.volume.GetMasterVolume().map(util::scalar_to_percent).unwrap_or(100),
                        s.volume.GetMute().map(|b| b.as_bool()).unwrap_or(false),
                    )
                };
                Stream {
                    index,
                    app_name: util::app_name(&s.display, exe.as_deref()),
                    binary: exe.as_deref().and_then(util::exe_file_name).map(str::to_string),
                    pid: (s.pid != 0).then_some(s.pid),
                    media_name: None,
                    icon_name: None,
                    // Đang phát ra nhiều thiết bị: báo thiết bị gộp (bản gốc thực ra ở nơi đỗ).
                    device_index: routed.iter().find(|(st, _)| *st == index).map_or(s.endpoint, |(_, d)| *d),
                    channels: 2,
                    volume_percent,
                    muted,
                    corked: !s.active,
                }
            })
            .collect();
        v.sort_by_key(|s| s.index);
        v
    }

    /// Chữ ký trạng thái để phát hiện thay đổi khi hỏi lại định kỳ.
    fn signature(&mut self) -> Result<String> {
        let snap = self.snapshot()?;
        let devices = self.devices_from(&snap);
        let streams = Self::streams_from(&snap);
        Ok(format!("{devices:?}\n{streams:?}"))
    }

    fn for_each_session(
        &self,
        stream: u32,
        f: impl Fn(&ISimpleAudioVolume) -> windows::core::Result<()>,
    ) -> Result<()> {
        let snap = self.snapshot()?;
        let g = snap.group_of(stream).ok_or_else(|| Error::StreamNotFound(format!("#{stream}")))?;
        for &m in &g.members {
            f(&snap.sessions[m].volume).map_err(|e| win_err("ISimpleAudioVolume", e))?;
        }
        Ok(())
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

fn friendly_name(dev: &IMMDevice) -> String {
    match unsafe { dev.OpenPropertyStore(STGM_READ) } {
        Ok(store) => read_string(&store, &PKEY_Device_FriendlyName),
        Err(_) => String::new(),
    }
}

fn unsupported<T>() -> Result<T> {
    Err(Error::Unsupported("windows".into()))
}

impl AudioBackend for WasapiBackend {
    fn connect(_client_name: &str) -> Result<Self> {
        let com = ComGuard::init()?;
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
                .map_err(|e| Error::Connect(format!("IMMDeviceEnumerator: {e}")))?;
        registry().users += 1;
        Ok(Self { enumerator, policy: None, last: None, _com: com })
    }

    fn capabilities(&self) -> Caps {
        Caps {
            per_app_route: true,
            stream_volume: true,
            set_default: true,
            // Thu âm theo tiến trình (process loopback, Windows 10 2004+), xem caption/capture/wasapi.rs.
            per_stream_capture: true,
            // Thu lại (process loopback) rồi phát lại ra từng thiết bị, xem wasapi_route.rs.
            multi_device: true,
            // Windows không báo trạng thái jack; mỗi cổng là một endpoint riêng.
            jack_detect: false,
            port_switch: false,
        }
    }

    fn default_device_name(&mut self) -> Result<Option<String>> {
        Ok(self.default_id())
    }

    fn devices(&mut self) -> Result<Vec<Device>> {
        let snap = self.snapshot()?;
        Ok(self.devices_from(&snap))
    }

    fn streams(&mut self) -> Result<Vec<Stream>> {
        let snap = self.snapshot()?;
        Ok(Self::streams_from(&snap))
    }

    /// Đặt thiết bị phát riêng cho tiến trình của luồng (như trang Cài đặt của Windows).
    /// App chuyển ngay nếu nó theo "thiết bị mặc định" (đa số app); app tự chọn thiết bị
    /// trong cài đặt riêng của nó thì không đổi.
    ///
    /// Thiết bị gộp ảo (nhiều thiết bị): thu ứng dụng rồi phát lại ra từng thiết bị, xem
    /// [`super::wasapi_route`].
    fn move_stream(&mut self, stream: u32, device: u32) -> Result<()> {
        let snap = self.snapshot()?;
        let g = snap.group_of(stream).ok_or_else(|| Error::StreamNotFound(format!("#{stream}")))?;
        let pid = snap.sessions[g.rep].pid;
        if pid == 0 {
            return Err(Error::Failed(crate::t!("luồng #{} không gắn với một tiến trình", stream)));
        }

        // Đích: thiết bị gộp -> các thành viên còn kết nối; thiết bị thật -> chính nó.
        let targets: Vec<&Endpoint> = if device >= COMBO_INDEX_BASE {
            let members = registry()
                .combos
                .iter()
                .find(|c| c.index == device)
                .map(|c| c.members.clone())
                .ok_or_else(|| Error::DeviceNotFound(format!("#{device}")))?;
            members.iter().filter_map(|m| snap.endpoints.iter().find(|e| &e.id == m)).collect()
        } else {
            snap.endpoints.iter().filter(|e| e.index == device).collect()
        };
        let ids: Vec<String> = targets.iter().map(|e| e.id.clone()).collect();
        let ep = match targets.as_slice() {
            [] => return Err(Error::DeviceNotFound(format!("#{device}"))),
            [one] => *one,
            _ => {
                if registry().routes.iter().any(|r| r.stream == stream && r.targets == ids && r.alive()) {
                    return Ok(()); // đã đúng chỗ
                }
                // Gỡ route cũ trước (ứng dụng về thiết bị cũ), drop ngoài khoá.
                let old = registry().take_route(stream);
                drop(old);
                let names: Vec<String> = snap.endpoints.iter().map(|e| friendly_name(&e.device)).collect();
                let infos: Vec<EndpointInfo> = snap
                    .endpoints
                    .iter()
                    .zip(&names)
                    .map(|(e, n)| EndpointInfo { id: &e.id, friendly: n })
                    .collect();
                let prefer = std::env::var(PARK_ENV).ok();
                let park = mix::pick_park(&infos, &ids, prefer.as_deref());
                let plan = mix::plan_route(&ids, park).expect("có ít nhất 2 thiết bị");
                let route = Route::start(stream, pid, device, ids, plan)?;
                // Luồng khác (watcher / worker) vừa kịp tạo route cho cùng ứng dụng: giữ route mới nhất.
                let replaced = {
                    let mut reg = registry();
                    let old = reg.take_route(stream);
                    reg.routes.push(route);
                    old
                };
                drop(replaced);
                return Ok(());
            }
        };

        // Một thiết bị: chuyển thẳng (gỡ route nhiều thiết bị nếu có — ứng dụng về thiết bị cũ
        // rồi được đặt sang thiết bị mới ngay sau đó).
        let old = registry().take_route(stream);
        drop(old);
        let path = util::persisted_device_id(&ep.id);
        if self.policy.is_none() {
            self.policy = Some(PolicyFactory::get()?);
        }
        self.policy.as_ref().expect("vừa tạo").set(pid, &path)
    }

    fn set_default_device(&mut self, name: &str) -> Result<()> {
        // Kiểm tra thiết bị có thật trước khi gọi API không công khai.
        self.device_by_id(name)?;
        let h = HSTRING::from(name);
        unsafe {
            let policy: ffi::IPolicyConfig = CoCreateInstance(&ffi::CLSID_POLICY_CONFIG_CLIENT, None, CLSCTX_ALL)
                .map_err(|e| win_err("IPolicyConfig", e))?;
            for role in [eConsole, eMultimedia] {
                policy
                    .SetDefaultEndpoint(PCWSTR(h.as_ptr()), role)
                    .ok()
                    .map_err(|e| win_err(&crate::t!("đặt thiết bị mặc định '{}'", name), e))?;
            }
        }
        Ok(())
    }

    fn set_stream_volume(&mut self, stream: &Stream, percent: u32) -> Result<()> {
        let v = util::percent_to_scalar(percent);
        self.for_each_session(stream.index, |s| unsafe { s.SetMasterVolume(v, std::ptr::null()) })
    }

    fn set_stream_mute(&mut self, stream: u32, mute: bool) -> Result<()> {
        self.for_each_session(stream, |s| unsafe { s.SetMute(mute, std::ptr::null()) })
    }

    fn set_device_volume(&mut self, device: &Device, percent: u32) -> Result<()> {
        if device.is_combo() {
            return unsupported();
        }
        let dev = self.device_by_id(&device.name)?;
        let vol = Self::endpoint_volume(&dev)?;
        unsafe { vol.SetMasterVolumeLevelScalar(util::percent_to_scalar(percent), std::ptr::null()) }
            .map_err(|e| win_err(&crate::t!("đặt âm lượng thiết bị #{}", device.index), e))
    }

    fn set_device_mute(&mut self, device: u32, mute: bool) -> Result<()> {
        if device >= COMBO_INDEX_BASE {
            return unsupported();
        }
        let (_, dev) = self.device_by_index(device)?;
        let vol = Self::endpoint_volume(&dev)?;
        unsafe { vol.SetMute(mute, std::ptr::null()) }
            .map_err(|e| win_err(&crate::t!("tắt/bật tiếng thiết bị #{}", device), e))
    }

    fn set_device_port(&mut self, _device: u32, _port: &str) -> Result<()> {
        unsupported()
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

    /// Chỉ giả lập `module-combine-sink` (thiết bị gộp); module khác không có trên Windows.
    fn load_module(&mut self, name: &str, args: &str) -> Result<u32> {
        if name != "module-combine-sink" {
            return unsupported();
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
            // Ứng dụng còn đang phát vào thiết bị gộp này: gỡ route (về thiết bị cũ của nó).
            let using: Vec<u32> = reg.routes.iter().filter(|r| r.device_index == index).map(|r| r.stream).collect();
            using.into_iter().filter_map(|s| reg.take_route(s)).collect()
        };
        drop(removed);
        Ok(())
    }

    fn subscribe(&mut self) -> Result<()> {
        self.last = Some(self.signature()?);
        Ok(())
    }

    fn wait_for_change(&mut self) -> Result<()> {
        loop {
            std::thread::sleep(POLL);
            let sig = self.signature()?;
            if self.last.as_deref() != Some(sig.as_str()) {
                self.last = Some(sig);
                return Ok(());
            }
        }
    }
}

impl Drop for WasapiBackend {
    fn drop(&mut self) {
        // Kết nối cuối cùng của tiến trình đóng: gỡ mọi route (ứng dụng về thiết bị cũ) và thiết bị gộp.
        let routes = {
            let mut reg = registry();
            reg.users = reg.users.saturating_sub(1);
            if reg.users > 0 {
                return;
            }
            reg.combos.clear();
            std::mem::take(&mut reg.routes)
        };
        drop(routes);
    }
}
