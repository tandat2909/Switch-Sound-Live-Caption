//! Lõi điều khiển định tuyến âm thanh theo từng ứng dụng.
//!
//! Trên Linux dùng giao thức PulseAudio (được PipeWire hỗ trợ qua pipewire-pulse) để
//! liệt kê thiết bị phát (sink), luồng phát của ứng dụng (sink-input) và
//! chuyển từng luồng sang thiết bị khác. Backend chọn theo nền tảng lúc biên dịch,
//! xem [`backend`].

pub mod backend;
pub mod config;
pub mod engine;
pub mod error;
pub mod i18n;
pub mod model;
pub mod routing;
pub mod select;
pub mod watcher;

pub use backend::{AudioBackend, Backend, Caps, MAX_VOLUME_PERCENT};
pub use config::{app_key, AiProvider, AppLevel, AiSettings, CaptionStyle, Config, Rule};
pub use error::{Error, Result};
pub use model::{Device, DeviceKind, Port, PortKind, Stream};
pub use watcher::{Event, Watcher};
