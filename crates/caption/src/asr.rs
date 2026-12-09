//! Nhận dạng giọng nói streaming (sherpa-onnx, zipformer transducer).

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::{Duration, SystemTime};

use sherpa_onnx::{OnlineRecognizer, OnlineRecognizerConfig, OnlineStream, OnlineTransducerModelConfig};

use crate::models;
use switch_sound_core::t;
use crate::SAMPLE_RATE;

#[derive(Debug, Clone)]
pub enum AsrEvent {
    /// Câu đang nói dở (sẽ còn thay đổi).
    Partial(String),
    /// Câu đã chốt. `lang`: mã ngôn ngữ nếu model có gắn thẻ (model đa ngôn ngữ).
    Final { text: String, lang: Option<String>, start: SystemTime, end: SystemTime },
}

pub(crate) fn pick(dir: &Path, prefix: &str) -> Option<String> {
    let mut files: Vec<_> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).collect();
    files.sort();
    let m: Vec<_> = files
        .iter()
        .filter(|p| {
            let n = p.file_name().unwrap().to_string_lossy();
            n.starts_with(prefix) && n.ends_with(".onnx")
        })
        .collect();
    m.iter()
        .find(|p| p.to_string_lossy().contains("int8"))
        .or(m.first())
        .map(|p| p.to_string_lossy().into_owned())
}

/// Cách chạy model: số luồng CPU và bộ xử lý ("cpu" | "gpu"; GPU = Vulkan, dùng cho Whisper).
#[derive(Debug, Clone, PartialEq)]
pub struct Compute {
    pub threads: i32,
    pub provider: String,
    /// GPU người dùng chọn (chỉ số của `whisper::list_gpus`); `None` = tự chọn, ưu tiên card rời.
    pub gpu_device: Option<i32>,
}

impl Default for Compute {
    fn default() -> Self {
        Self { threads: 2, provider: "cpu".into(), gpu_device: None }
    }
}

fn compute_cell() -> &'static RwLock<Compute> {
    static C: OnceLock<RwLock<Compute>> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// Đổi cách chạy; model nạp sau đó dùng cấu hình mới (model đang dùng giữ nguyên tới khi nạp lại).
pub fn set_compute(c: Compute) {
    let mut cur = compute_cell().write().unwrap();
    if *cur != c {
        *cur = c;
        cache().lock().unwrap().clear();
    }
}

pub fn compute() -> Compute {
    compute_cell().read().unwrap().clone()
}

/// Model đã nạp dùng chung cho mọi cửa sổ phụ đề (mỗi cửa sổ một OnlineStream riêng).
/// Giữ `Weak`: khi cửa sổ phụ đề cuối cùng dùng model đóng lại, model được giải phóng khỏi RAM.
fn cache() -> &'static Mutex<HashMap<String, Weak<OnlineRecognizer>>> {
    static C: OnceLock<Mutex<HashMap<String, Weak<OnlineRecognizer>>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

pub fn load(id: &str) -> Result<Arc<OnlineRecognizer>, String> {
    if let Some(r) = cache().lock().unwrap().get(id).and_then(Weak::upgrade) {
        return Ok(r);
    }
    let entry = models::speech(id).ok_or_else(|| t!("không có model '{}'", id))?;
    let dir = entry.path();
    if !entry.is_installed() {
        return Err(t!("chưa tải model {}", entry.label));
    }
    let c = compute();
    let mut cfg = OnlineRecognizerConfig::default();
    cfg.model_config.transducer = OnlineTransducerModelConfig {
        encoder: pick(&dir, "encoder"),
        decoder: pick(&dir, "decoder"),
        joiner: pick(&dir, "joiner"),
    };
    cfg.model_config.tokens = Some(dir.join("tokens.txt").to_string_lossy().into_owned());
    cfg.model_config.num_threads = c.threads.max(1);
    // Zipformer (onnxruntime bản CPU) luôn chạy CPU — đã nhanh hơn thời gian thực nhiều lần.
    // GPU (Vulkan) chỉ dùng cho Whisper.
    cfg.model_config.provider = Some("cpu".into());
    cfg.decoding_method = Some("greedy_search".into());
    cfg.enable_endpoint = true;
    cfg.rule1_min_trailing_silence = 2.0; // im lặng dài khi chưa nói gì
    cfg.rule2_min_trailing_silence = 0.7; // ngắt nghỉ sau khi đã nói -> chốt câu
    cfg.rule3_min_utterance_length = 20.0; // nói liền quá 20 s -> chốt câu
    let rec = Arc::new(OnlineRecognizer::create(&cfg).ok_or_else(|| t!("không nạp được model nhận dạng"))?);
    let mut c = cache().lock().unwrap();
    c.retain(|_, w| w.strong_count() > 0);
    c.insert(id.to_string(), Arc::downgrade(&rec));
    Ok(rec)
}

/// Phiên nhận dạng cho một luồng âm thanh (Zipformer hoặc Whisper).
pub enum Transcriber {
    Zip(ZipEngine),
    Whisper(Box<crate::whisper::WhisperEngine>),
    Offline(Box<crate::offline::OfflineEngine>),
    Api(Box<crate::api_stt::ApiEngine>),
    Realtime(Box<crate::realtime_stt::RealtimeEngine>),
}

impl Transcriber {
    pub fn new(model_id: &str) -> Result<Self, String> {
        let entry = models::speech(model_id).ok_or_else(|| t!("không có model '{}'", model_id))?;
        match entry.engine() {
            models::Engine::Zipformer => Ok(Transcriber::Zip(ZipEngine::new(model_id)?)),
            models::Engine::ZipformerOffline => {
                Ok(Transcriber::Offline(Box::new(crate::offline::OfflineEngine::new(model_id)?)))
            }
            models::Engine::Whisper => {
                let c = compute();
                let gpu = (c.provider != "cpu").then_some(c.gpu_device);
                Ok(Transcriber::Whisper(Box::new(crate::whisper::WhisperEngine::new(&entry, gpu, c.threads)?)))
            }
            models::Engine::Api => {
                let routes = crate::ai_bridge::get();
                let route = routes.stt.ok_or_else(|| switch_sound_core::t!("Chưa chọn nhà cung cấp AI để nhận dạng"))?;
                Ok(Transcriber::Api(Box::new(crate::api_stt::ApiEngine::new(route.endpoint, routes.stt_lang)?)))
            }
            models::Engine::ApiRealtime => {
                let routes = crate::ai_bridge::get();
                let route = routes.stt.ok_or_else(|| switch_sound_core::t!("Chưa chọn nhà cung cấp AI để nhận dạng"))?;
                Ok(Transcriber::Realtime(Box::new(crate::realtime_stt::RealtimeEngine::new(route.endpoint, routes.stt_lang)?)))
            }
        }
    }

    pub fn accept(&mut self, samples: &[f32]) -> Vec<AsrEvent> {
        match self {
            Transcriber::Zip(z) => z.accept(samples),
            Transcriber::Whisper(w) => w.accept(samples),
            Transcriber::Offline(o) => o.accept(samples),
            Transcriber::Api(a) => a.accept(samples),
            Transcriber::Realtime(r) => r.accept(samples),
        }
    }

    /// Sự kiện đến không theo nhịp âm thanh (nhận dạng realtime qua mạng). Gọi khi chờ âm thanh.
    pub fn poll(&mut self) -> Vec<AsrEvent> {
        match self {
            Transcriber::Realtime(r) => r.poll(),
            _ => Vec::new(),
        }
    }

    pub fn flush(&mut self) -> Option<AsrEvent> {
        match self {
            Transcriber::Zip(z) => z.flush(),
            Transcriber::Whisper(w) => w.flush(),
            Transcriber::Offline(o) => o.flush(),
            Transcriber::Api(a) => a.flush(),
            Transcriber::Realtime(r) => r.flush(),
        }
    }

    pub fn set_base(&mut self, t: SystemTime) {
        match self {
            Transcriber::Zip(z) => z.set_base(t),
            Transcriber::Whisper(w) => w.set_base(t),
            Transcriber::Offline(o) => o.set_base(t),
            Transcriber::Api(a) => a.set_base(t),
            Transcriber::Realtime(r) => r.set_base(t),
        }
    }

    pub fn rebase_now(&mut self) {
        self.set_base(SystemTime::now());
    }
}

/// Zipformer streaming (sherpa-onnx).
pub struct ZipEngine {
    rec: Arc<OnlineRecognizer>,
    stream: OnlineStream,
    last_partial: String,
    seg_start: Option<SystemTime>,
    seg_lang: Option<String>,
    /// Mốc thời gian của mẫu âm thanh đầu tiên; thời gian câu = base + vị trí trong dòng âm thanh.
    base: SystemTime,
    /// Số mẫu âm thanh thật đã nhận (không tính khoảng lặng mồi).
    fed: u64,
}

impl ZipEngine {
    pub fn new(model_id: &str) -> Result<Self, String> {
        let rec = load(model_id)?;
        let stream = rec.create_stream();
        // Model đa ngôn ngữ cần ~1 s im lặng ở đầu để ổn định, nếu không sẽ chỉ ra thẻ ngôn ngữ ("ENG").
        stream.accept_waveform(SAMPLE_RATE as i32, &vec![0.0; SAMPLE_RATE as usize]);
        Ok(Self {
            rec,
            stream,
            last_partial: String::new(),
            seg_start: None,
            seg_lang: None,
            base: SystemTime::now(),
            fed: 0,
        })
    }

    /// Thời điểm (theo dòng âm thanh) của mẫu vừa nhận.
    fn now_audio(&self) -> SystemTime {
        self.base + Duration::from_secs_f64(self.fed as f64 / SAMPLE_RATE as f64)
    }

    /// Đặt mốc: mẫu đầu tiên được thu lúc `t` (gọi trước khi đưa âm thanh vào).
    pub fn set_base(&mut self, t: SystemTime) {
        self.base = t;
        self.fed = 0;
    }


    /// Đưa thêm âm thanh (f32 mono 16 kHz), trả về các sự kiện mới.
    pub fn accept(&mut self, samples: &[f32]) -> Vec<AsrEvent> {
        let mut ev = Vec::new();
        self.stream.accept_waveform(SAMPLE_RATE as i32, samples);
        self.fed += samples.len() as u64;
        while self.rec.is_ready(&self.stream) {
            self.rec.decode(&self.stream);
        }
        let raw = self.rec.get_result(&self.stream).map(|r| r.text).unwrap_or_default();
        if let Some(l) = lang_tag(&raw) {
            self.seg_lang = Some(l);
        }
        let text = tidy(&raw);
        if text != self.last_partial {
            if self.seg_start.is_none() && !text.is_empty() {
                // Chữ đầu tiên thường ra trễ ~0.5 s so với lúc bắt đầu nói.
                let t = self.now_audio();
                self.seg_start = Some(t.checked_sub(Duration::from_millis(500)).unwrap_or(t));
            }
            self.last_partial = text.clone();
            ev.push(AsrEvent::Partial(text.clone()));
        }
        if self.rec.is_endpoint(&self.stream) {
            if !text.is_empty() {
                ev.push(AsrEvent::Final {
                    text,
                    lang: self.seg_lang.take(),
                    start: self.seg_start.unwrap_or_else(|| self.now_audio()),
                    end: self.now_audio(),
                });
            }
            self.rec.reset(&self.stream);
            self.last_partial.clear();
            self.seg_start = None;
            self.seg_lang = None;
        }
        ev
    }
}

impl ZipEngine {
    /// Nguồn dừng: chốt nốt câu đang nói dở (nếu có).
    pub fn flush(&mut self) -> Option<AsrEvent> {
        // Thêm chút im lặng để model nhả nốt các từ cuối.
        self.stream.accept_waveform(SAMPLE_RATE as i32, &vec![0.0; (SAMPLE_RATE as usize) * 6 / 10]);
        while self.rec.is_ready(&self.stream) {
            self.rec.decode(&self.stream);
        }
        let raw = self.rec.get_result(&self.stream).map(|r| r.text).unwrap_or_default();
        let lang = lang_tag(&raw).or(self.seg_lang.take());
        let text = tidy(&raw);
        self.rec.reset(&self.stream);
        self.last_partial.clear();
        let start = self.seg_start.take();
        let end = self.now_audio();
        (!text.is_empty()).then(|| AsrEvent::Final { text, lang, start: start.unwrap_or(end), end })
    }
}

/// Chuẩn hoá chữ: model đa ngôn ngữ trả tiếng Anh IN HOA -> viết thường, hoa chữ cái đầu câu.
pub fn tidy(raw: &str) -> String {
    let cleaned = strip_lang_tags(raw);
    let t = cleaned.trim();
    if t.is_empty() {
        return String::new();
    }
    let letters: Vec<char> = t.chars().filter(|c| c.is_alphabetic()).collect();
    let mostly_upper = !letters.is_empty()
        && letters.iter().filter(|c| c.is_uppercase()).count() * 10 >= letters.len() * 8;
    let base = if mostly_upper { t.to_lowercase() } else { t.to_string() };
    let mut c = base.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Đoán ngôn ngữ theo chữ viết khi model không gắn thẻ.
pub fn guess_lang(text: &str) -> Option<&'static str> {
    const VI: &str = "ăâđêôơưàảãáạằẳẵắặầẩẫấậèẻẽéẹềểễếệìỉĩíịòỏõóọồổỗốộờởỡớợùủũúụừửữứựỳỷỹýỵ";
    let (mut latin, mut han) = (0, 0);
    for c in text.chars() {
        let lc = c.to_lowercase().next().unwrap_or(c);
        match c as u32 {
            0x3040..=0x30FF => return Some("ja"), // có Hiragana/Katakana: chắc chắn tiếng Nhật
            0xAC00..=0xD7AF | 0x1100..=0x11FF => return Some("ko"),
            0x0E00..=0x0E7F => return Some("th"),
            0x0400..=0x04FF => return Some("ru"),
            0x0600..=0x06FF => return Some("ar"),
            0x4E00..=0x9FFF => han += 1,
            _ if VI.contains(lc) => return Some("vi"),
            _ if c.is_ascii_alphabetic() => latin += 1,
            _ => {}
        }
    }
    if han > 0 {
        Some("zh")
    } else {
        (latin > 0).then_some("en")
    }
}

/// Thẻ ngôn ngữ đầu tiên trong chữ thô: "<VI> ..." -> "vi".
pub fn lang_tag(raw: &str) -> Option<String> {
    let i = raw.find('<')?;
    let j = raw[i..].find('>')? + i;
    let tag = &raw[i + 1..j];
    (tag.len() == 2 && tag.chars().all(|c| c.is_ascii_uppercase())).then(|| tag.to_ascii_lowercase())
}

/// Bỏ thẻ ngôn ngữ của model đa ngôn ngữ: "<VI>", "<EN>"...
fn strip_lang_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('<') {
        out.push_str(&rest[..i]);
        let after = &rest[i..];
        match after.find('>') {
            Some(j) if j <= 4 && after[1..j].chars().all(|c| c.is_ascii_uppercase()) => rest = &after[j + 1..],
            _ => {
                out.push('<');
                rest = &after[1..];
            }
        }
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::tidy;

    #[test]
    fn tidy_normalizes_case() {
        assert_eq!(tidy("  AFTER EARLY NIGHTFALL "), "After early nightfall");
        assert_eq!(tidy("những nơi đã khống chế"), "Những nơi đã khống chế");
        assert_eq!(tidy("Ask not what NASA can do."), "Ask not what NASA can do.");
        assert_eq!(tidy(""), "");
        assert_eq!(tidy("<VI> xin chào <EN> HELLO"), "Xin chào HELLO");
        assert_eq!(tidy("<EN> GOOD MORNING"), "Good morning");
        assert_eq!(tidy("a < b"), "A < b");
        assert_eq!(super::lang_tag("<VI> xin chào"), Some("vi".into()));
        assert_eq!(super::lang_tag("hello"), None);
        assert_eq!(super::guess_lang("Những nơi đã khống chế"), Some("vi"));
        assert_eq!(super::guess_lang("Ask not what your country"), Some("en"));
        assert_eq!(super::guess_lang("会議は明日"), Some("ja"));
        assert_eq!(super::guess_lang("会议明天"), Some("zh"));
        assert_eq!(super::guess_lang("..."), None);
    }
}
