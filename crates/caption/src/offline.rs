//! Zipformer không streaming (VD: viet-asr) qua sherpa-onnx.
//!
//! Model chỉ nhận cả câu, nên ta tự làm "streaming" như chính viet-asr:
//! - Silero VAD cắt âm thanh thành câu theo khoảng lặng;
//! - trong lúc đang nói, nhận dạng lại phần đã nói (mỗi ~0.6 s) để hiện chữ tạm;
//! - hết câu (VAD trả đoạn) thì nhận dạng cả đoạn một lần và chốt.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, SystemTime};

use sherpa_onnx::{
    OfflineRecognizer, OfflineRecognizerConfig, OfflineTransducerModelConfig, SileroVadModelConfig, VadModelConfig,
    VoiceActivityDetector,
};

use crate::asr::{compute, pick, tidy, AsrEvent};
use crate::models;
use crate::SAMPLE_RATE;
use switch_sound_core::t;

/// Cửa sổ của Silero VAD (mẫu, ở 16 kHz).
const WINDOW: usize = 512;
/// Khoảng lặng để chốt câu (viet-asr dùng 1.2 s / 0.5 s / 0.3 s theo độ dài câu;
/// VAD của sherpa-onnx chỉ có một ngưỡng nên lấy mức giữa).
const MIN_SILENCE: f32 = 0.5;
/// Câu dài quá thì VAD tự cắt (viet-asr: 30 s; để ngắn hơn cho chữ chốt sớm).
const MAX_SPEECH: f32 = 20.0;
/// Nhận dạng lại chữ tạm khi câu dài thêm max(0.64 s, 25% phần đã nhận dạng) — như viet-asr.
const PARTIAL_EVERY: usize = SAMPLE_RATE as usize * 64 / 100;
/// Đoạn ngắn hơn 0.1 s không nhận dạng.
const MIN_DECODE: usize = SAMPLE_RATE as usize / 10;
/// Chữ tạm chỉ nhận dạng tối đa ngần này giây cuối (đỡ tốn CPU với câu dài).
const PARTIAL_MAX: usize = SAMPLE_RATE as usize * 15;

/// Giữ `Weak`: model chỉ nằm trong RAM khi còn phiên phụ đề dùng nó.
fn cache() -> &'static Mutex<HashMap<String, Weak<OfflineRecognizer>>> {
    static C: OnceLock<Mutex<HashMap<String, Weak<OfflineRecognizer>>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

fn load(id: &str) -> Result<Arc<OfflineRecognizer>, String> {
    let c = compute();
    let key = format!("{id}@{}", c.threads);
    if let Some(r) = cache().lock().unwrap().get(&key).and_then(Weak::upgrade) {
        return Ok(r);
    }
    let entry = models::speech(id).ok_or_else(|| t!("không có model '{}'", id))?;
    if !entry.is_installed() {
        return Err(t!("chưa tải model {}", entry.label));
    }
    let dir = entry.path();
    let mut cfg = OfflineRecognizerConfig::default();
    cfg.model_config.transducer = OfflineTransducerModelConfig {
        encoder: pick(&dir, "encoder"),
        decoder: pick(&dir, "decoder"),
        joiner: pick(&dir, "joiner"),
    };
    cfg.model_config.tokens = Some(dir.join("tokens.txt").to_string_lossy().into_owned());
    cfg.model_config.num_threads = c.threads.max(1);
    cfg.model_config.provider = Some("cpu".into());
    // Giống pipeline của viet-asr: modified beam search, 4 đường.
    cfg.decoding_method = Some("modified_beam_search".into());
    cfg.max_active_paths = 4;
    let rec = Arc::new(OfflineRecognizer::create(&cfg).ok_or_else(|| t!("không nạp được model nhận dạng (offline)"))?);
    let mut c = cache().lock().unwrap();
    c.retain(|_, w| w.strong_count() > 0);
    c.insert(key, Arc::downgrade(&rec));
    Ok(rec)
}

pub(crate) fn vad() -> Result<VoiceActivityDetector, String> {
    vad_with(MIN_SILENCE, MAX_SPEECH)
}

/// VAD với ngưỡng riêng: `min_silence` (giây im lặng để chốt câu), `max_speech` (câu dài hơn thì VAD
/// tự cắt ở chỗ giọng yếu nhất gần đó).
pub(crate) fn vad_with(min_silence: f32, max_speech: f32) -> Result<VoiceActivityDetector, String> {
    let path = models::silero_onnx_path();
    if !path.exists() {
        return Err(t!("thiếu model VAD silero_vad.onnx"));
    }
    let cfg = VadModelConfig {
        silero_vad: SileroVadModelConfig {
            model: Some(path.to_string_lossy().into_owned()),
            threshold: 0.5,
            min_silence_duration: min_silence,
            min_speech_duration: 0.2,
            window_size: WINDOW as i32,
            max_speech_duration: max_speech,
        },
        sample_rate: SAMPLE_RATE as i32,
        num_threads: 1,
        provider: Some("cpu".into()),
        ..Default::default()
    };
    VoiceActivityDetector::create(&cfg, 60.0).ok_or_else(|| t!("không tạo được VAD"))
}

pub struct OfflineEngine {
    rec: Arc<OfflineRecognizer>,
    vad: VoiceActivityDetector,
    /// Mẫu chưa đủ một cửa sổ VAD.
    pending: Vec<f32>,
    /// Âm thanh của câu đang nói (để nhận dạng chữ tạm).
    speech: Vec<f32>,
    in_speech: bool,
    speech_start: u64,
    since_partial: usize,
    last_partial: String,
    /// Mốc thời gian của mẫu thứ `base_at` trong dòng âm thanh đưa vào VAD.
    base: SystemTime,
    base_at: u64,
    /// Tổng số mẫu đã đưa vào VAD.
    fed: u64,
}

impl OfflineEngine {
    pub fn new(model_id: &str) -> Result<Self, String> {
        Ok(Self {
            rec: load(model_id)?,
            vad: vad()?,
            pending: Vec::new(),
            speech: Vec::new(),
            in_speech: false,
            speech_start: 0,
            since_partial: 0,
            last_partial: String::new(),
            base: SystemTime::now(),
            base_at: 0,
            fed: 0,
        })
    }

    pub fn set_base(&mut self, t: SystemTime) {
        self.base = t;
        self.base_at = self.fed + self.pending.len() as u64;
    }

    fn time_at(&self, sample: u64) -> SystemTime {
        let rel = sample.saturating_sub(self.base_at);
        self.base + Duration::from_secs_f64(rel as f64 / SAMPLE_RATE as f64)
    }

    fn recognize(&self, samples: &[f32]) -> String {
        if samples.len() < MIN_DECODE {
            return String::new();
        }
        let stream = self.rec.create_stream();
        stream.accept_waveform(SAMPLE_RATE as i32, samples);
        self.rec.decode(&stream);
        tidy(&stream.get_result().map(|r| r.text).unwrap_or_default())
    }

    /// Lấy các câu VAD đã cắt xong.
    fn drain_segments(&mut self, ev: &mut Vec<AsrEvent>) {
        while !self.vad.is_empty() {
            let Some(seg) = self.vad.front() else { break };
            let start = seg.start().max(0) as u64;
            let samples = seg.samples().to_vec();
            self.vad.pop();
            let text = self.recognize(&samples);
            if !text.is_empty() {
                ev.push(AsrEvent::Final {
                    text,
                    lang: None,
                    start: self.time_at(start),
                    end: self.time_at(start + samples.len() as u64),
                });
            }
            self.speech.clear();
            self.since_partial = 0;
            self.last_partial.clear();
            self.in_speech = false;
        }
    }

    pub fn accept(&mut self, samples: &[f32]) -> Vec<AsrEvent> {
        let mut ev = Vec::new();
        self.pending.extend_from_slice(samples);
        let mut off = 0;
        while self.pending.len() - off >= WINDOW {
            let win = self.pending[off..off + WINDOW].to_vec();
            off += WINDOW;
            self.vad.accept_waveform(&win);
            self.fed += WINDOW as u64;
            let detected = self.vad.detected();
            if detected && !self.in_speech {
                self.in_speech = true;
                self.speech.clear();
                self.since_partial = 0;
                // VAD báo trễ một chút: lấy lùi ~0.3 s để không mất chữ đầu.
                self.speech_start = self.fed.saturating_sub(SAMPLE_RATE as u64 * 3 / 10);
            }
            if self.in_speech {
                self.speech.extend_from_slice(&win);
                self.since_partial += WINDOW;
            }
            self.drain_segments(&mut ev);
        }
        self.pending.drain(..off);

        if self.in_speech && self.since_partial >= PARTIAL_EVERY.max(self.speech.len() / 4) {
            self.since_partial = 0;
            let from = self.speech.len().saturating_sub(PARTIAL_MAX);
            let text = self.recognize(&self.speech[from..]);
            if !text.is_empty() && text != self.last_partial {
                self.last_partial = text.clone();
                ev.push(AsrEvent::Partial(text));
            }
        }
        ev
    }

    /// Nguồn dừng: chốt câu đang nói dở.
    pub fn flush(&mut self) -> Option<AsrEvent> {
        if !self.pending.is_empty() {
            let rest = std::mem::take(&mut self.pending);
            self.vad.accept_waveform(&rest);
            self.fed += rest.len() as u64;
        }
        self.vad.flush();
        let mut ev = Vec::new();
        self.drain_segments(&mut ev);
        if ev.is_empty() && self.in_speech && !self.speech.is_empty() {
            let text = self.recognize(&self.speech);
            if !text.is_empty() {
                ev.push(AsrEvent::Final {
                    text,
                    lang: None,
                    start: self.time_at(self.speech_start),
                    end: self.time_at(self.fed),
                });
            }
        }
        self.vad.reset();
        self.speech.clear();
        self.in_speech = false;
        self.last_partial.clear();
        // Gộp các câu còn lại thành một (thường chỉ có một).
        let mut it = ev.into_iter().filter_map(|e| match e {
            AsrEvent::Final { text, start, end, .. } => Some((text, start, end)),
            _ => None,
        });
        let (mut text, start, mut end) = it.next()?;
        for (t, _, e) in it {
            text.push(' ');
            text.push_str(&t);
            end = e;
        }
        Some(AsrEvent::Final { text, lang: None, start, end })
    }
}
