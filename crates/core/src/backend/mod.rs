//! Lớp điều khiển âm thanh theo nền tảng.
//!
//! - Linux: [`pulse::PulseBackend`] (giao thức PulseAudio, chạy trên pipewire-pulse).
//! - Windows: `wasapi::WasapiBackend` (WASAPI / Core Audio, Windows 10 1803+).
//! - macOS 14.2+: `coreaudio::CoreAudioBackend` (Core Audio, chuyển ứng dụng bằng process tap).
//! - Hệ điều hành khác: [`stub::StubBackend`], mọi thao tác trả về [`crate::Error::Unsupported`]
//!   (giữ cho crate biên dịch được trong lúc chờ bản CoreAudio).
//!
//! Phần còn lại của code dùng kiểu [`Backend`] (chọn lúc biên dịch) qua trait [`AudioBackend`].

use crate::error::Result;
use crate::model::{Device, Stream};

#[cfg(target_os = "linux")]
pub mod pulse;
#[cfg(target_os = "linux")]
pub use pulse::{percent_to_volume, volume_to_percent, PulseBackend};
/// Backend của nền tảng hiện tại.
#[cfg(target_os = "linux")]
pub type Backend = PulseBackend;

#[cfg(windows)]
pub mod wasapi;
#[cfg(windows)]
pub use wasapi::WasapiBackend;
/// Backend của nền tảng hiện tại.
#[cfg(windows)]
pub type Backend = WasapiBackend;
/// Phần thuần của backend WASAPI (biên dịch cả khi chạy test trên Linux).
#[cfg(any(windows, test))]
pub mod wasapi_util;
/// Phát một ứng dụng ra nhiều thiết bị trên Windows (thu process loopback, phát lại).
#[cfg(windows)]
pub mod wasapi_route;
/// Phần thuần của `wasapi_route`: định dạng mẫu, bộ đệm chống giật, bù lệch đồng hồ.
#[cfg(any(windows, test))]
pub mod wasapi_mix;

#[cfg(target_os = "macos")]
pub mod coreaudio;
#[cfg(target_os = "macos")]
pub mod coreaudio_route;
#[cfg(target_os = "macos")]
mod coreaudio_sys;
#[cfg(target_os = "macos")]
pub use coreaudio::CoreAudioBackend;
/// Backend của nền tảng hiện tại.
#[cfg(target_os = "macos")]
pub type Backend = CoreAudioBackend;
/// Phần thuần của backend macOS (test chạy được trên mọi hệ điều hành). Windows dùng lại
/// `ComboArgs`, `COMBO_INDEX_BASE`, `write_buffer` cho thiết bị gộp ảo.
#[cfg(any(target_os = "macos", windows, test))]
pub mod coreaudio_util;


#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub mod stub;
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub use stub::StubBackend;
/// Backend của nền tảng hiện tại.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub type Backend = StubBackend;

/// Giới hạn âm lượng tối đa cho phép (phần trăm).
pub const MAX_VOLUME_PERCENT: u32 = 150;

/// Những gì backend của nền tảng làm được; giao diện đọc để ẩn tính năng không có.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Caps {
    /// Chuyển từng luồng / ứng dụng sang thiết bị phát khác.
    pub per_app_route: bool,
    /// Một luồng phát ra nhiều thiết bị cùng lúc.
    pub multi_device: bool,
    /// Biết trạng thái cắm/rút jack của từng cổng (tai nghe dây).
    pub jack_detect: bool,
    /// Đổi cổng của thiết bị (VD: loa trong <-> jack tai nghe).
    pub port_switch: bool,
    /// Thu âm riêng một luồng (cho phụ đề).
    pub per_stream_capture: bool,
    /// Âm lượng / tắt tiếng riêng từng luồng.
    pub stream_volume: bool,
    /// Đặt thiết bị phát mặc định.
    pub set_default: bool,
}

impl Caps {
    /// Có mọi khả năng (Linux / PulseAudio).
    pub const ALL: Caps = Caps {
        per_app_route: true,
        multi_device: true,
        jack_detect: true,
        port_switch: true,
        per_stream_capture: true,
        stream_volume: true,
        set_default: true,
    };
    /// Không có khả năng nào (backend giả).
    pub const NONE: Caps = Caps {
        per_app_route: false,
        multi_device: false,
        jack_detect: false,
        port_switch: false,
        per_stream_capture: false,
        stream_volume: false,
        set_default: false,
    };
}

/// Các thao tác điều khiển âm thanh mà phần còn lại của app dùng.
///
/// Kết nối đồng bộ: mỗi lệnh chặn tới khi máy chủ âm thanh trả lời.
pub trait AudioBackend {
    /// Kết nối tới máy chủ âm thanh, `client_name` là tên hiện trong danh sách client.
    fn connect(client_name: &str) -> Result<Self>
    where
        Self: Sized;

    /// Khả năng của backend trên nền tảng này.
    fn capabilities(&self) -> Caps;

    /// Tên các thiết bị KHÔNG chỉnh được âm lượng (VD trên macOS: màn hình HDMI / DisplayPort không có điều
    /// khiển âm lượng). Giao diện làm mờ thanh âm lượng của chúng. Mặc định: thiết bị nào cũng chỉnh được.
    fn fixed_volume_devices(&mut self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }

    /// Tên thiết bị phát mặc định.
    fn default_device_name(&mut self) -> Result<Option<String>>;
    /// Thiết bị phát, sắp theo index.
    fn devices(&mut self) -> Result<Vec<Device>>;
    /// Luồng phát của ứng dụng, sắp theo index.
    fn streams(&mut self) -> Result<Vec<Stream>>;

    /// Chuyển một luồng sang thiết bị phát khác.
    fn move_stream(&mut self, stream: u32, device: u32) -> Result<()>;
    /// Đặt thiết bị phát mặc định (cho các ứng dụng không có quy tắc riêng).
    fn set_default_device(&mut self, name: &str) -> Result<()>;
    fn set_stream_volume(&mut self, stream: &Stream, percent: u32) -> Result<()>;
    fn set_stream_mute(&mut self, stream: u32, mute: bool) -> Result<()>;
    fn set_device_volume(&mut self, device: &Device, percent: u32) -> Result<()>;
    fn set_device_mute(&mut self, device: u32, mute: bool) -> Result<()>;
    /// Đổi cổng của thiết bị (VD: loa trong <-> jack tai nghe).
    fn set_device_port(&mut self, device: u32, port: &str) -> Result<()>;

    /// Danh sách module đang nạp: (index, tham số). Dùng cho sink gộp (PulseAudio).
    fn modules(&mut self) -> Result<Vec<(u32, String)>>;
    /// Nạp module (VD: `module-combine-sink`), trả về index.
    fn load_module(&mut self, name: &str, args: &str) -> Result<u32>;
    fn unload_module(&mut self, index: u32) -> Result<()>;

    /// Đăng ký nhận sự kiện thay đổi thiết bị / luồng / cổng.
    fn subscribe(&mut self) -> Result<()>;
    /// Chặn cho tới khi có thay đổi (cần gọi `subscribe` trước).
    fn wait_for_change(&mut self) -> Result<()>;
}
