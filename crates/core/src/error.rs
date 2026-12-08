use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("không kết nối được máy chủ âm thanh: {0}")]
    Connect(String),
    #[error("lỗi PulseAudio/PipeWire: {0}")]
    Pulse(String),
    #[error("thao tác bị huỷ")]
    Cancelled,
    #[error("không tìm thấy thiết bị phát khớp với '{0}'")]
    DeviceNotFound(String),
    #[error("'{query}' khớp nhiều thiết bị: {candidates:?}")]
    AmbiguousDevice { query: String, candidates: Vec<String> },
    #[error("không tìm thấy luồng âm thanh khớp với '{0}'")]
    StreamNotFound(String),
    #[error("thao tác thất bại: {0}")]
    Failed(String),
    #[error("chưa hỗ trợ điều khiển âm thanh trên hệ điều hành này ({0})")]
    Unsupported(String),
}

pub type Result<T> = std::result::Result<T, Error>;
