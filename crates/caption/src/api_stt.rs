//! Nhận dạng giọng nói qua AI API (OpenAI / Groq… `/audio/transcriptions`).
//!
//! Silero VAD cắt câu như engine offline; mỗi câu gửi lên API ở một luồng nền (lần lượt, giữ thứ tự)
//! để luồng thu âm không bị chặn. Kết quả trả về ở lần gọi `accept` kế tiếp.

use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, SystemTime};

use sherpa_onnx::VoiceActivityDetector;
use switch_sound_ai::Endpoint;

use crate::asr::{tidy, AsrEvent};
use crate::SAMPLE_RATE;

const WINDOW: usize = 512;
/// Đoạn ngắn hơn 0.3 s không gửi (tiếng động, ho…).
const MIN_SEND: usize = SAMPLE_RATE as usize * 3 / 10;
/// Khoảng lặng để chốt câu. Ngắn hơn engine offline (0,5 s): qua API không có chữ tạm, người nói nhanh
/// thường chỉ ngừng 0,3–0,4 s giữa câu; với 0,5 s, cả đoạn dồn tới giới hạn dưới mới bị cắt.
const MIN_SILENCE: f32 = 0.3;
/// Câu dài hơn thì VAD tự cắt (ở chỗ giọng yếu nhất). 8 s: chữ hiện đều, không chờ 20 s như engine offline.
const MAX_SPEECH: f32 = 8.0;

struct Job {
    samples: Vec<f32>,
    start: SystemTime,
    end: SystemTime,
}

pub struct ApiEngine {
    vad: VoiceActivityDetector,
    pending: Vec<f32>,
    jobs: Option<Sender<Job>>,
    results: Receiver<AsrEvent>,
    in_flight: usize,
    base: SystemTime,
    base_at: u64,
    fed: u64,
}

impl ApiEngine {
    pub fn new(endpoint: Endpoint, lang: Option<String>) -> Result<Self, String> {
        let vad = crate::offline::vad_with(MIN_SILENCE, MAX_SPEECH)?;
        let (jtx, jrx) = mpsc::channel::<Job>();
        let (rtx, rrx) = mpsc::channel::<AsrEvent>();
        // Luồng gửi API: kết thúc khi ApiEngine bị huỷ (kênh jobs đóng).
        std::thread::Builder::new()
            .name("caption-api-stt".into())
            .spawn(move || {
                for job in jrx {
                    let ev = match switch_sound_ai::transcribe(&endpoint, &job.samples, SAMPLE_RATE, lang.as_deref()) {
                        Ok(t) => AsrEvent::Final { text: tidy(&t), lang: None, start: job.start, end: job.end },
                        Err(e) => AsrEvent::Final {
                            text: switch_sound_core::t!("[lỗi nhận dạng qua API: {}]", e),
                            lang: None,
                            start: job.start,
                            end: job.end,
                        },
                    };
                    if rtx.send(ev).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            vad,
            pending: Vec::new(),
            jobs: Some(jtx),
            results: rrx,
            in_flight: 0,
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
        self.base + Duration::from_secs_f64(sample.saturating_sub(self.base_at) as f64 / SAMPLE_RATE as f64)
    }

    fn send_segments(&mut self) {
        while !self.vad.is_empty() {
            let Some(seg) = self.vad.front() else { break };
            let start = seg.start().max(0) as u64;
            let samples = seg.samples().to_vec();
            self.vad.pop();
            if samples.len() < MIN_SEND {
                continue;
            }
            let job = Job { start: self.time_at(start), end: self.time_at(start + samples.len() as u64), samples };
            if let Some(tx) = &self.jobs {
                if tx.send(job).is_ok() {
                    self.in_flight += 1;
                }
            }
        }
    }

    fn drain(&mut self, out: &mut Vec<AsrEvent>) {
        while let Ok(ev) = self.results.try_recv() {
            self.in_flight = self.in_flight.saturating_sub(1);
            if matches!(&ev, AsrEvent::Final { text, .. } if !text.is_empty()) {
                out.push(ev);
            }
        }
    }

    pub fn accept(&mut self, samples: &[f32]) -> Vec<AsrEvent> {
        let mut out = Vec::new();
        self.pending.extend_from_slice(samples);
        let mut off = 0;
        while self.pending.len() - off >= WINDOW {
            self.vad.accept_waveform(&self.pending[off..off + WINDOW]);
            self.fed += WINDOW as u64;
            off += WINDOW;
        }
        self.pending.drain(..off);
        self.send_segments();
        if self.vad.detected() {
            out.push(AsrEvent::Partial("…".into()));
        }
        self.drain(&mut out);
        out
    }

    /// Nguồn dừng: gửi nốt câu dở, chờ các câu đang gửi (tối đa 20 s), gộp thành một kết quả.
    pub fn flush(&mut self) -> Option<AsrEvent> {
        if !self.pending.is_empty() {
            let rest = std::mem::take(&mut self.pending);
            self.vad.accept_waveform(&rest);
            self.fed += rest.len() as u64;
        }
        self.vad.flush();
        self.send_segments();
        let mut texts = Vec::new();
        let (mut first, mut last) = (None, None);
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while self.in_flight > 0 {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match self.results.recv_timeout(left) {
                Ok(AsrEvent::Final { text, start, end, .. }) => {
                    self.in_flight -= 1;
                    if !text.is_empty() {
                        first.get_or_insert(start);
                        last = Some(end);
                        texts.push(text);
                    }
                }
                Ok(_) => self.in_flight -= 1,
                Err(_) => break,
            }
        }
        self.vad.reset();
        let (start, end) = (first?, last?);
        Some(AsrEvent::Final { text: texts.join(" "), lang: None, start, end })
    }
}

impl Drop for ApiEngine {
    fn drop(&mut self) {
        // Đóng kênh để luồng gửi API tự kết thúc.
        self.jobs.take();
    }
}
