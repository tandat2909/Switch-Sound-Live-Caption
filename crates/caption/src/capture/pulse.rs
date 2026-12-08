//! Thu âm một sink-input qua PulseAudio (`pa_stream_set_monitor_stream`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::Duration;

use libpulse_binding as pulse;
use pulse::context::{Context, FlagSet as CtxFlags, State as CtxState};
use pulse::def::BufferAttr;
use pulse::mainloop::standard::{IterateResult, Mainloop};
use pulse::sample::{Format, Spec};
use pulse::stream::{FlagSet as StreamFlags, PeekResult, State as StreamState, Stream};

use super::{CaptureEvent, SOURCE_GONE};
use crate::SAMPLE_RATE;
use switch_sound_core::t;

fn iterate(ml: &mut Mainloop) -> Result<(), String> {
    match ml.iterate(false) {
        IterateResult::Success(_) => Ok(()),
        IterateResult::Quit(_) => Err(t!("mainloop dừng")),
        IterateResult::Err(e) => Err(e.to_string().unwrap_or_default()),
    }
}

pub(super) fn run(sink_input: u32, monitor: &str, tx: &Sender<CaptureEvent>, stop: &AtomicBool) -> Result<(), String> {
    let mut ml = Mainloop::new().ok_or("mainloop")?;
    let mut ctx = Context::new(&ml, "switch-sound-caption").ok_or("context")?;
    // Luôn ngắt kết nối khi thoát (kể cả khi lỗi): context giữ tham chiếu tới mọi stream
    // đã tạo, chỉ `disconnect` mới gỡ chúng; nếu không, context + stream + socket bị rò.
    let r = record(&mut ml, &mut ctx, sink_input, monitor, tx, stop);
    ctx.disconnect();
    r
}

fn record(
    ml: &mut Mainloop,
    ctx: &mut Context,
    sink_input: u32,
    monitor: &str,
    tx: &Sender<CaptureEvent>,
    stop: &AtomicBool,
) -> Result<(), String> {
    ctx.connect(None, CtxFlags::NOFLAGS, None).map_err(|e| e.to_string().unwrap_or_default())?;
    loop {
        iterate(ml)?;
        match ctx.get_state() {
            CtxState::Ready => break,
            CtxState::Failed | CtxState::Terminated => return Err(t!("không kết nối được máy chủ âm thanh")),
            _ => std::thread::sleep(Duration::from_millis(5)),
        }
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
    }

    let spec = Spec { format: Format::F32le, channels: 1, rate: SAMPLE_RATE };
    let mut stream = Stream::new(ctx, &t!("Switch Sound – phụ đề"), &spec, None).ok_or_else(|| t!("tạo stream"))?;
    let r = pump(ml, &mut stream, sink_input, monitor, tx, stop);
    stream.disconnect().ok();
    r
}

fn pump(
    ml: &mut Mainloop,
    stream: &mut Stream,
    sink_input: u32,
    monitor: &str,
    tx: &Sender<CaptureEvent>,
    stop: &AtomicBool,
) -> Result<(), String> {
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
        iterate(ml)?;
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
    Ok(())
}
