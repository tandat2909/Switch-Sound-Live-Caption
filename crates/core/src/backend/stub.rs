//! Backend giả cho hệ điều hành chưa hỗ trợ: mọi thao tác trả về [`Error::Unsupported`].
//! Sẽ được thay bằng `wasapi.rs` (Windows) và `coreaudio.rs` (macOS).

use super::{AudioBackend, Caps};
use crate::error::{Error, Result};
use crate::model::{Device, Stream};

pub struct StubBackend {
    _private: (),
}

fn unsupported<T>() -> Result<T> {
    Err(Error::Unsupported(std::env::consts::OS.into()))
}

impl AudioBackend for StubBackend {
    fn connect(_client_name: &str) -> Result<Self> {
        unsupported()
    }

    fn capabilities(&self) -> Caps {
        Caps::NONE
    }

    fn default_device_name(&mut self) -> Result<Option<String>> {
        unsupported()
    }

    fn devices(&mut self) -> Result<Vec<Device>> {
        unsupported()
    }

    fn streams(&mut self) -> Result<Vec<Stream>> {
        unsupported()
    }

    fn move_stream(&mut self, _stream: u32, _device: u32) -> Result<()> {
        unsupported()
    }

    fn set_default_device(&mut self, _name: &str) -> Result<()> {
        unsupported()
    }

    fn set_stream_volume(&mut self, _stream: &Stream, _percent: u32) -> Result<()> {
        unsupported()
    }

    fn set_stream_mute(&mut self, _stream: u32, _mute: bool) -> Result<()> {
        unsupported()
    }

    fn set_device_volume(&mut self, _device: &Device, _percent: u32) -> Result<()> {
        unsupported()
    }

    fn set_device_mute(&mut self, _device: u32, _mute: bool) -> Result<()> {
        unsupported()
    }

    fn set_device_port(&mut self, _device: u32, _port: &str) -> Result<()> {
        unsupported()
    }

    fn modules(&mut self) -> Result<Vec<(u32, String)>> {
        unsupported()
    }

    fn load_module(&mut self, _name: &str, _args: &str) -> Result<u32> {
        unsupported()
    }

    fn unload_module(&mut self, _index: u32) -> Result<()> {
        unsupported()
    }

    fn subscribe(&mut self) -> Result<()> {
        unsupported()
    }

    fn wait_for_change(&mut self) -> Result<()> {
        unsupported()
    }
}
