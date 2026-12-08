//! Thu âm riêng một luồng phát (sink-input) — không thu micro, không lẫn app khác.
//!
//! Dùng `pa_stream_set_monitor_stream`: một luồng ghi âm gắn vào đúng sink-input,
//! nhận âm thanh dạng f32 mono 16 kHz (máy chủ âm thanh tự chuyển đổi).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use libpulse_binding as pulse;
use pulse::context::{Context, FlagSet as CtxFlags, State as CtxState};
use pulse::def::BufferAttr;
use pulse::mainloop::standard::{IterateResult, Mainloop};
use pulse::sample::{Format, Spec};
use pulse::stream::{FlagSet as StreamFlags, PeekResult, State as StreamState, Stream};

use crate::SAMPLE_RATE;

/// Lý do kết thúc khi luồng nguồn không còn (để phía trên phân biệt với lỗi thật).
pub const SOURCE_GONE: &str = "nguồn đã ngừng phát hoặc được chuyển sang thiết bị khác";

pub enum CaptureEvent {
    /// Một đoạn âm thanh (f32, mono, 16 kHz).
    Audio(Vec<f32>),
    /// Thu âm kết thúc: luồng đóng, bị chuyển thiết bị, hoặc lỗi.
    Ended(String),
}

/// Đang thu âm; drop hoặc gọi [`Capture::stop`] để dừng.
pub struct Capture {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Capture {
    /// `sink_input`: index luồng cần thu; `monitor_source`: nguồn monitor của thiết bị luồng đang phát ra.
    pub fn start(sink_input: u32, monitor_source: String, tx: Sender<CaptureEvent>) -> Capture {
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let handle = std::thread::Builder::new()
            .name(format!("capture-{sink_input}"))
            .spawn(move || {
                let reason = match run(sink_input, &monitor_source, &tx, &s) {
                    Ok(()) => "đã dừng".to_string(),
                    Err(e) => e,
                };
                let _ = tx.send(CaptureEvent::Ended(reason));
            })
            .expect("tạo luồng thu âm");
        Capture { stop, handle: Some(handle) }
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop();
    }
}

fn iterate(ml: &mut Mainloop) -> Result<(), String> {
    match ml.iterate(false) {
        IterateResult::Success(_) => Ok(()),
        IterateResult::Quit(_) => Err("mainloop dừng".into()),
        IterateResult::Err(e) => Err(e.to_string().unwrap_or_default()),
    }
}

fn run(sink_input: u32, monitor: &str, tx: &Sender<CaptureEvent>, stop: &AtomicBool) -> Result<(), String> {
    let mut ml = Mainloop::new().ok_or("mainloop")?;
    let mut ctx = Context::new(&ml, "switch-sound-caption").ok_or("context")?;
    ctx.connect(None, CtxFlags::NOFLAGS, None).map_err(|e| e.to_string().unwrap_or_default())?;
    loop {
        iterate(&mut ml)?;
        match ctx.get_state() {
            CtxState::Ready => break,
            CtxState::Failed | CtxState::Terminated => return Err("không kết nối được máy chủ âm thanh".into()),
            _ => std::thread::sleep(Duration::from_millis(5)),
        }
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
    }

    let spec = Spec { format: Format::F32le, channels: 1, rate: SAMPLE_RATE };
    let mut stream = Stream::new(&mut ctx, "Switch Sound – phụ đề", &spec, None).ok_or("tạo stream")?;
    stream
        .set_monitor_stream(sink_input)
        .map_err(|e| e.to_string().unwrap_or_default())?;
    // Nhận dữ liệu theo từng khối ~100 ms.
    let frag = (SAMPLE_RATE / 10 * 4) as u32;
    let attr = BufferAttr { maxlength: u32::MAX, tlength: u32::MAX, prebuf: u32::MAX, minreq: u32::MAX, fragsize: frag };
    // DONT_MOVE: luồng bị chuyển sang thiết bị khác thì kết thúc, phía trên sẽ thu lại từ thiết bị mới.
    stream
        .connect_record(Some(monitor), Some(&attr), StreamFlags::ADJUST_LATENCY | StreamFlags::DONT_MOVE)
        .map_err(|e| e.to_string().unwrap_or_default())?;

    let mut buf: Vec<f32> = Vec::with_capacity(SAMPLE_RATE as usize / 5);
    while !stop.load(Ordering::Relaxed) {
        iterate(&mut ml)?;
        match stream.get_state() {
            StreamState::Ready => {}
            // Luồng nguồn đóng (app ngừng phát) hoặc bị chuyển sang thiết bị khác.
            StreamState::Failed | StreamState::Terminated => return Err(SOURCE_GONE.into()),
            _ => {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
        }
        let mut got = false;
        while stream.readable_size().unwrap_or(0) > 0 {
            match stream.peek().map_err(|e| e.to_string().unwrap_or_default())? {
                PeekResult::Empty => break,
                PeekResult::Hole(n) => {
                    buf.extend(std::iter::repeat(0.0).take(n / 4));
                    stream.discard().ok();
                }
                PeekResult::Data(bytes) => {
                    buf.extend(bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])));
                    stream.discard().ok();
                }
            }
            got = true;
        }
        if buf.len() >= (SAMPLE_RATE / 10) as usize {
            if tx.send(CaptureEvent::Audio(std::mem::take(&mut buf))).is_err() {
                break; // phía nhận đã đóng
            }
        }
        if !got {
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    stream.disconnect().ok();
    ctx.disconnect();
    Ok(())
}
