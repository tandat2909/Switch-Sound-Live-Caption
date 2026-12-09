//! Hệ điều hành chưa có nguồn thông tin bài đang phát: mọi hàm không làm gì.

use switch_sound_core::Backend;

use super::TrackInfo;

pub fn start(_changed: impl Fn() + Send + 'static) {}

pub fn sync(_be: &mut Backend) -> switch_sound_core::Result<()> {
    Ok(())
}

pub fn remember(_stream: u32, _targets: &[String]) {}

pub fn forget(_stream: u32) {}

pub fn info(_stream: u32) -> Option<TrackInfo> {
    None
}

pub fn track_of(_stream: u32) -> Option<String> {
    None
}

pub fn stream_of(_trackid: &str) -> Option<u32> {
    None
}
