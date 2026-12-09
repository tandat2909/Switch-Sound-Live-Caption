//! switch-sound-whisper: nhận dạng giọng nói bằng Whisper, chạy được trên GPU mọi hãng qua Vulkan
//! (Linux / Windows) hoặc Metal (macOS).
//!
//! Đầu vào (stdin): âm thanh f32 little-endian, mono, 16 kHz, liên tục.
//! Đầu ra (stdout): mỗi dòng một JSON
//!   {"t":"ready","gpu":true}
//!   {"t":"speaking","on":true}
//!   {"t":"partial","text":"..."}   (câu đang nói dở, còn thay đổi; bản chốt là "final")
//!   {"t":"final","text":"...","lang":"vi","start":1.23,"end":4.56}   (giây tính từ mẫu đầu tiên)
//!   {"t":"error","msg":"..."}
//!
//! Tham số: --model <ggml.bin> --vad <ggml-silero.bin> [--gpu] [--gpu-device N] [--threads N] [--lang xx|auto]
//!
//! `--list-gpus`: in các GPU whisper.cpp dùng được (mỗi dòng một JSON) rồi thoát, không nạp model:
//!   {"t":"gpu","index":0,"name":"Intel(R) UHD Graphics 630 · Vulkan","discrete":false,"cuda":false}
//! `index` là số truyền cho `--gpu-device`. Không có `--gpu-device` thì tự chọn (xem `auto_gpu`).
//!
//! Bản `--features cuda` (switch-sound-whisper-cuda) có cả backend CUDA lẫn Vulkan.

use std::io::{Read, Write};
use std::sync::mpsc;
use std::time::{Duration, Instant};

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
/// Phụ đề tạm: Whisper không streaming được như Zipformer, nên khi đang nói cứ khoảng chừng này lại
/// nhận dạng phần câu đang dở và gửi "partial". Máy chậm (CPU, model lớn) thì tự giãn nhịp ra
/// (gấp đôi thời gian một lần nhận dạng) để không dồn âm thanh chưa xử lý.
const PARTIAL_EVERY: Duration = Duration::from_millis(1000);
/// Câu dở ngắn hơn chừng này thì chưa đáng nhận dạng tạm.
const PARTIAL_MIN: usize = SR * 3 / 4;

fn emit(v: serde_json::Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

/// Bỏ các nhãn âm thanh Whisper tự thêm khi có nhạc / tiếng động: `[Music]`, `(cười)`, `*chạy*`, `♪`.
/// Chỉ còn nhãn (không có chữ thật) thì trả chuỗi rỗng.
fn clean(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut close: Option<char> = None;
    for c in raw.chars() {
        match close {
            Some(end) if c == end => close = None,
            Some(_) => {}
            None => match c {
                '[' => close = Some(']'),
                '(' => close = Some(')'),
                '*' => close = Some('*'),
                '♪' | '♫' | '♬' | '♩' => {}
                _ => out.push(c),
            },
        }
    }
    // Nhãn mở mà không đóng (Whisper cắt giữa chừng) thì phần sau coi như nhãn luôn.
    let t = out.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().all(|c| !c.is_alphanumeric()) {
        return String::new();
    }
    t
}

struct Args {
    model: String,
    vad: String,
    gpu: bool,
    gpu_device: Option<i32>,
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
        gpu_device: get("--gpu-device").and_then(|v| v.parse().ok()),
        threads: get("--threads").and_then(|v| v.parse().ok()).unwrap_or(4),
        lang: get("--lang").unwrap_or_else(|| "auto".into()),
    }
}

struct Gpu {
    /// Chỉ số theo cách đếm của whisper.cpp (`whisper_backend_init_gpu`): chỉ đếm thiết bị GPU / IGPU.
    index: i32,
    /// "Tên card · backend", VD "Quadro T2000 · CUDA". Bản CUDA có cả backend Vulkan nên một card
    /// NVIDIA hiện hai lần; thêm backend để phân biệt.
    name: String,
    /// Card rời (GPU) hay tích hợp (IGPU).
    discrete: bool,
    /// Backend CUDA (chỉ có trong bản build `--features cuda`).
    cuda: bool,
}

/// Các GPU whisper.cpp dùng được, đánh số đúng như `WhisperContextParameters::gpu_device`.
fn gpus() -> Vec<Gpu> {
    use whisper_rs::whisper_rs_sys as sys;
    let (gpu, igpu) =
        (sys::ggml_backend_dev_type_GGML_BACKEND_DEVICE_TYPE_GPU, sys::ggml_backend_dev_type_GGML_BACKEND_DEVICE_TYPE_IGPU);
    let mut out = Vec::new();
    // SAFETY: các hàm registry của ggml chỉ đọc danh sách thiết bị đã đăng ký (backend biên dịch tĩnh);
    // chuỗi mô tả do ggml giữ suốt đời tiến trình.
    unsafe {
        for i in 0..sys::ggml_backend_dev_count() {
            let dev = sys::ggml_backend_dev_get(i);
            let ty = sys::ggml_backend_dev_type(dev);
            if ty != gpu && ty != igpu {
                continue;
            }
            let desc = std::ffi::CStr::from_ptr(sys::ggml_backend_dev_description(dev)).to_string_lossy().into_owned();
            // Tên thiết bị ggml: "CUDA0", "Vulkan1", "MTL0"... -> phần chữ là backend.
            let dev_name = std::ffi::CStr::from_ptr(sys::ggml_backend_dev_name(dev)).to_string_lossy().into_owned();
            let backend = dev_name.trim_end_matches(|c: char| c.is_ascii_digit()).to_string();
            let cuda = backend == "CUDA";
            let name = if backend.is_empty() { desc } else { format!("{desc} · {backend}") };
            out.push(Gpu { index: out.len() as i32, name, discrete: ty == gpu, cuda });
        }
    }
    out
}

/// Tự chọn GPU: card rời chạy Vulkan, rồi CUDA, rồi card đầu tiên (card tích hợp).
///
/// whisper.cpp mặc định lấy GPU đầu tiên theo thứ tự Vulkan trả về; laptop có cả Intel UHD lẫn
/// NVIDIA thì Intel thường đứng trước, nên Whisper chạy trên card tích hợp (có khi chậm hơn cả CPU).
/// Vulkan đứng trước CUDA vì đo trên Quadro T2000 (Windows, driver WDDM), 55 s âm thanh: small
/// Vulkan 9 s / CUDA 22 s, large-v3-turbo Q5 Vulkan 24 s / CUDA 44 s. CUDA vẫn chọn tay được.
fn auto_gpu(list: &[Gpu]) -> i32 {
    list.iter()
        .find(|g| g.discrete && !g.cuda)
        .or_else(|| list.iter().find(|g| g.cuda))
        .or(list.first())
        .map_or(0, |g| g.index)
}

fn main() {
    i18n::init_from_env();
    if std::env::args().any(|x| x == "--list-gpus") {
        for g in gpus() {
            emit(json!({"t": "gpu", "index": g.index, "name": g.name, "discrete": g.discrete, "cuda": g.cuda}));
        }
        return;
    }
    let a = args();
    let mut cp = WhisperContextParameters::default();
    cp.use_gpu(a.gpu);
    if a.gpu {
        let list = gpus();
        let dev = a.gpu_device.filter(|d| list.iter().any(|g| g.index == *d)).unwrap_or_else(|| auto_gpu(&list));
        if let Some(g) = list.iter().find(|g| g.index == dev) {
            eprintln!("GPU {}: {} ({})", g.index, g.name, if g.discrete { "card rời" } else { "card tích hợp" });
        }
        cp.gpu_device(dev);
    }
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

    // Nhận dạng một đoạn: (chữ, ngôn ngữ); rỗng / lỗi thì None.
    let transcribe = |state: &mut whisper_rs::WhisperState, audio: &[f32]| -> Option<(String, String)> {
        if audio.len() < SR / 4 {
            return None;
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
        state.full(p, audio).ok()?;
        let text: Vec<String> =
            (0..state.full_n_segments()).filter_map(|i| state.get_segment(i)).map(|s| s.to_string()).collect();
        let text = clean(&text.join(" "));
        if text.is_empty() {
            return None;
        }
        let lang = if a.lang == "auto" {
            whisper_rs::get_lang_str(state.full_lang_id_from_state()).unwrap_or("").to_string()
        } else {
            a.lang.clone()
        };
        Some((text, lang))
    };
    // Chốt câu. `shown`: chữ tạm đang hiện cho câu này. Khi có nhạc, lần nhận dạng cuối đôi khi chỉ ra
    // nhãn (VD "*chạy*", bị `clean` bỏ) dù các lần tạm trước đó đã có lời: khi đó chốt bằng chữ tạm,
    // không để mất cả câu.
    let recognize = |state: &mut whisper_rs::WhisperState, audio: &[f32], start: usize, shown: &mut Option<String>| {
        let fallback = shown.take();
        let result = transcribe(state, audio).or_else(|| {
            fallback.map(|t| (t, if a.lang == "auto" { String::new() } else { a.lang.clone() }))
        });
        if let Some((text, lang)) = result {
            emit(json!({
                "t": "final", "text": text, "lang": lang,
                "start": start as f64 / SR as f64,
                "end": (start + audio.len()) as f64 / SR as f64,
            }));
        }
    };
    let mut shown: Option<String> = None;
    // Lần nhận dạng tạm gần nhất và nhịp hiện tại (giãn ra nếu máy chậm).
    let mut last_partial = Instant::now();
    let mut partial_every = PARTIAL_EVERY;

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
        // Đầu câu đang nói dở (đoạn VAD đầu tiên chưa chốt), cho phụ đề tạm.
        let mut pending: Option<usize> = None;
        let buf_secs = buf.len() as f32 / SR as f32;
        for i in 0..n {
            let (Some(t0), Some(t1)) = (segs.get_segment_start_timestamp(i), segs.get_segment_end_timestamp(i)) else {
                continue;
            };
            let (s0, s1) = ((t0 / 100.0 * SR as f32) as usize, ((t1 / 100.0 * SR as f32) as usize).min(buf.len()));
            last_end = s1;
            // Câu đã kết thúc khi phía sau có đủ khoảng lặng (hoặc hết dữ liệu).
            if buf_secs - t1 / 100.0 >= END_SILENCE || eof {
                recognize(&mut state, &buf[s0..s1], buf_origin + s0, &mut shown);
                cut_to = s1;
            } else {
                pending.get_or_insert(s0);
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
            shown = None;
        } else if buf.len() - cut_to > MAX_UTTERANCE {
            // Nói liền quá dài: nhận dạng luôn phần đang có.
            recognize(&mut state, &buf[cut_to..], buf_origin + cut_to, &mut shown);
            cut_to = buf.len();
        } else if let Some(p0) = pending.filter(|_| now_speaking && !eof) {
            // Phụ đề tạm cho câu đang nói dở (từ đầu câu tới mẫu mới nhất).
            if buf.len() - p0 >= PARTIAL_MIN && last_partial.elapsed() >= partial_every {
                let t = Instant::now();
                if let Some((text, _)) = transcribe(&mut state, &buf[p0..]) {
                    emit(json!({"t": "partial", "text": text}));
                    shown = Some(text);
                }
                partial_every = PARTIAL_EVERY.max(t.elapsed() * 2);
                last_partial = Instant::now();
            }
        }
        buf.drain(..cut_to);
        buf_origin += cut_to;
    }
}

#[cfg(test)]
mod tests {
    use super::clean;

    #[test]
    fn clean_bo_nhan_am_thanh() {
        assert_eq!(clean("*chạy*"), "");
        assert_eq!(clean(" [Music] "), "");
        assert_eq!(clean("♪ ♪"), "");
        assert_eq!(clean("(cười) Xin chào [nhạc]  các bạn"), "Xin chào các bạn");
        assert_eq!(clean("Mưa vẫn mưa bay ♪"), "Mưa vẫn mưa bay");
        assert_eq!(clean("Khi tóc còn *xanh"), "Khi tóc còn");
        assert_eq!(clean("Bình thường, không nhãn."), "Bình thường, không nhãn.");
    }
}
