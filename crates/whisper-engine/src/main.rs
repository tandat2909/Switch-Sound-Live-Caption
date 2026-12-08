//! switch-sound-whisper: nhận dạng giọng nói bằng Whisper, chạy được trên GPU mọi hãng qua Vulkan
//! (Linux / Windows) hoặc Metal (macOS).
//!
//! Đầu vào (stdin): âm thanh f32 little-endian, mono, 16 kHz, liên tục.
//! Đầu ra (stdout): mỗi dòng một JSON
//!   {"t":"ready","gpu":true}
//!   {"t":"speaking","on":true}
//!   {"t":"final","text":"...","lang":"vi","start":1.23,"end":4.56}   (giây tính từ mẫu đầu tiên)
//!   {"t":"error","msg":"..."}
//!
//! Tham số: --model <ggml.bin> --vad <ggml-silero.bin> [--gpu] [--threads N] [--lang xx|auto]

use std::io::{Read, Write};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::json;
use switch_sound_core::{i18n, t};
use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperVadContext,
    WhisperVadContextParams, WhisperVadParams,
};

const SR: usize = 16_000;
/// Câu dài quá thì cắt cưỡng bức.
const MAX_UTTERANCE: usize = SR * 15;
/// Cần chừng này im lặng sau câu mới coi là hết câu.
const END_SILENCE: f32 = 0.6;

fn emit(v: serde_json::Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

fn clean(raw: &str) -> String {
    let t = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let t = t.trim();
    let bracketed = (t.starts_with('[') && t.ends_with(']')) || (t.starts_with('(') && t.ends_with(')'));
    if bracketed || t.chars().all(|c| !c.is_alphanumeric()) {
        return String::new();
    }
    t.to_string()
}

struct Args {
    model: String,
    vad: String,
    gpu: bool,
    threads: i32,
    lang: String,
}

fn args() -> Args {
    let a: Vec<String> = std::env::args().collect();
    let get = |k: &str| a.iter().position(|x| x == k).and_then(|i| a.get(i + 1)).cloned();
    Args {
        model: get("--model").unwrap_or_default(),
        vad: get("--vad").unwrap_or_default(),
        gpu: a.iter().any(|x| x == "--gpu"),
        threads: get("--threads").and_then(|v| v.parse().ok()).unwrap_or(4),
        lang: get("--lang").unwrap_or_else(|| "auto".into()),
    }
}

fn main() {
    i18n::init_from_env();
    let a = args();
    let mut cp = WhisperContextParameters::default();
    cp.use_gpu(a.gpu);
    let ctx = match WhisperContext::new_with_params(&a.model, cp) {
        Ok(c) => c,
        Err(e) => return emit(json!({"t": "error", "msg": t!("không nạp được Whisper: {}", e)})),
    };
    let mut state = match ctx.create_state() {
        Ok(s) => s,
        Err(e) => return emit(json!({"t": "error", "msg": e.to_string()})),
    };
    let mut vp = WhisperVadContextParams::new();
    vp.set_n_threads(1);
    vp.set_use_gpu(false); // VAD rất nhẹ, để CPU
    let mut vad = match WhisperVadContext::new(&a.vad, vp) {
        Ok(v) => v,
        Err(e) => return emit(json!({"t": "error", "msg": t!("không nạp được VAD: {}", e)})),
    };
    emit(json!({"t": "ready", "gpu": a.gpu}));

    // Đọc stdin ở luồng riêng.
    let (tx, rx) = mpsc::channel::<Vec<f32>>();
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut buf = vec![0u8; 4 * 1600];
        let mut carry: Vec<u8> = Vec::new();
        loop {
            match stdin.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    carry.extend_from_slice(&buf[..n]);
                    let whole = carry.len() / 4 * 4;
                    let s: Vec<f32> = carry[..whole]
                        .chunks_exact(4)
                        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                        .collect();
                    carry.drain(..whole);
                    if tx.send(s).is_err() {
                        break;
                    }
                }
            }
        }
    });

    let mut buf: Vec<f32> = Vec::new(); // âm thanh chưa nhận dạng
    let mut buf_origin: usize = 0; // vị trí (mẫu) của buf[0] trong cả dòng
    let mut speaking = false;
    let mut since_check = 0usize;
    let mut eof = false;

    let recognize = |state: &mut whisper_rs::WhisperState, audio: &[f32], start: usize| {
        if audio.len() < SR / 4 {
            return;
        }
        let mut p = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        p.set_language(Some(&a.lang));
        p.set_n_threads(a.threads.max(1));
        p.set_no_context(true);
        p.set_suppress_blank(true);
        p.set_print_progress(false);
        p.set_print_realtime(false);
        p.set_print_timestamps(false);
        p.set_print_special(false);
        if state.full(p, audio).is_err() {
            return;
        }
        let text: Vec<String> =
            (0..state.full_n_segments()).filter_map(|i| state.get_segment(i)).map(|s| s.to_string()).collect();
        let text = clean(&text.join(" "));
        if text.is_empty() {
            return;
        }
        let lang = if a.lang == "auto" {
            whisper_rs::get_lang_str(state.full_lang_id_from_state()).unwrap_or("").to_string()
        } else {
            a.lang.clone()
        };
        emit(json!({
            "t": "final", "text": text, "lang": lang,
            "start": start as f64 / SR as f64,
            "end": (start + audio.len()) as f64 / SR as f64,
        }));
    };

    while !eof {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(s) => {
                since_check += s.len();
                buf.extend(s);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => eof = true,
        }
        // Chạy VAD mỗi ~0.5 s âm thanh mới.
        if since_check < SR / 2 && !eof {
            continue;
        }
        since_check = 0;
        let mut params = WhisperVadParams::new();
        params.set_threshold(0.5);
        params.set_min_speech_duration(250);
        params.set_min_silence_duration((END_SILENCE * 1000.0) as i32);
        params.set_speech_pad(100);
        let Ok(segs) = vad.segments_from_samples(params, &buf) else {
            eprintln!("vad lỗi, buf={}", buf.len());
            continue;
        };
        eprintln!("vad: buf={:.1}s segs={} eof={eof}", buf.len() as f32 / SR as f32, segs.num_segments());
        let n = segs.num_segments();
        let (mut cut_to, mut last_end) = (0usize, 0usize);
        let buf_secs = buf.len() as f32 / SR as f32;
        for i in 0..n {
            let (Some(t0), Some(t1)) = (segs.get_segment_start_timestamp(i), segs.get_segment_end_timestamp(i)) else {
                continue;
            };
            let (s0, s1) = ((t0 / 100.0 * SR as f32) as usize, ((t1 / 100.0 * SR as f32) as usize).min(buf.len()));
            last_end = s1;
            // Câu đã kết thúc khi phía sau có đủ khoảng lặng (hoặc hết dữ liệu).
            if buf_secs - t1 / 100.0 >= END_SILENCE || eof {
                recognize(&mut state, &buf[s0..s1], buf_origin + s0);
                cut_to = s1;
            }
        }
        let now_speaking = n > 0 && cut_to < last_end;
        if now_speaking != speaking {
            speaking = now_speaking;
            emit(json!({"t": "speaking", "on": speaking}));
        }
        if n == 0 {
            // Không có tiếng nói: chỉ giữ 1 s cuối (đầu câu có thể đang tới).
            cut_to = buf.len().saturating_sub(SR);
        } else if buf.len() - cut_to > MAX_UTTERANCE {
            // Nói liền quá dài: nhận dạng luôn phần đang có.
            recognize(&mut state, &buf[cut_to..], buf_origin + cut_to);
            cut_to = buf.len();
        }
        buf.drain(..cut_to);
        buf_origin += cut_to;
    }
}
