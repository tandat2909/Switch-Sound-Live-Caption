//! Danh mục model: model có sẵn + model người dùng tự thêm (custom.json).
//! Model tải về khi dùng lần đầu, lưu trong ~/.local/share/switch-sound/models.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use switch_sound_core::t;

/// Linux: ~/.local/share/switch-sound/models ($XDG_DATA_HOME),
/// Windows: %LOCALAPPDATA%\switch-sound\models, macOS: ~/Library/Application Support/switch-sound/models.
pub fn models_dir() -> PathBuf {
    let base = dirs::data_local_dir().unwrap_or_else(|| PathBuf::from("."));
    base.join("switch-sound").join("models")
}

pub fn translate_dir() -> PathBuf {
    models_dir().join("translate")
}

/// Model có sẵn mặc định cho phụ đề.
pub const DEFAULT_SPEECH: &str = "multi";

/// Nơi lấy model.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Source {
    /// Gói .tar.bz2 / .tar.gz chứa một thư mục model (như bản phát hành sherpa-onnx).
    Archive { url: String },
    /// Các file trong một repo Hugging Face.
    Hf { repo: String, files: Vec<String> },
    /// Một file đơn qua URL (VD: model Whisper ggml .bin).
    File { url: String },
    /// Thư mục có sẵn trên máy (không tải, không xoá).
    Local { path: String },
}

/// Bộ máy nhận dạng.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    /// sherpa-onnx streaming Zipformer: chữ hiện ngay khi nói, nhẹ, chạy CPU.
    #[default]
    Zipformer,
    /// whisper.cpp: theo từng câu (cắt bằng VAD), chính xác hơn, chạy được GPU qua Vulkan.
    Whisper,
    /// sherpa-onnx Zipformer không streaming (VD: viet-asr): cắt câu bằng Silero VAD,
    /// chữ tạm được nhận dạng lại theo đoạn đang nói, chốt khi hết câu.
    #[serde(rename = "zipformer-offline")]
    ZipformerOffline,
    /// Nhận dạng qua AI API (OpenAI / Groq…): mục ảo, chỉ có khi đã chọn nhà cung cấp trong Cài đặt > AI API.
    Api,
    /// Nhận dạng realtime qua AI API (WebSocket, OpenAI Realtime): mục ảo như `Api`,
    /// có khi nhà cung cấp hỗ trợ và đã chọn "Realtime" trong Cài đặt > AI API.
    #[serde(rename = "api-realtime")]
    ApiRealtime,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SpeechEntry {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub engine: Engine,
    /// Mã ngôn ngữ, ngăn cách bởi dấu phẩy. Một ngôn ngữ = mọi câu là ngôn ngữ đó.
    pub langs: String,
    pub source: Source,
    #[serde(default)]
    pub size_mb: u32,
    #[serde(skip)]
    pub builtin: bool,
}

/// Kiểu model dịch.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum TranslateKind {
    /// Một cặp ngôn ngữ cố định (Marian / Opus-MT).
    Pair,
    /// Nhiều ngôn ngữ, dùng token __xx__ (M2M100).
    M2m100,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TranslationEntry {
    pub id: String,
    pub label: String,
    pub kind: TranslateKind,
    /// Với kiểu Pair: ngôn ngữ nguồn / đích.
    #[serde(default)]
    pub src: Option<String>,
    #[serde(default)]
    pub tgt: Option<String>,
    pub source: Source,
    #[serde(default)]
    pub size_mb: u32,
    #[serde(skip)]
    pub builtin: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Custom {
    #[serde(default)]
    pub speech: Vec<SpeechEntry>,
    #[serde(default)]
    pub translation: Vec<TranslationEntry>,
}

const ASR: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models";

fn hf(repo: &str, files: &[&str]) -> Source {
    Source::Hf { repo: repo.into(), files: files.iter().map(|s| s.to_string()).collect() }
}

pub fn builtin_speech() -> Vec<SpeechEntry> {
    vec![
        SpeechEntry {
            id: "en".into(),
            label: t!("Tiếng Anh (Zipformer streaming)"),
            engine: Engine::Zipformer,
            langs: "en".into(),
            source: Source::Archive { url: format!("{ASR}/sherpa-onnx-streaming-zipformer-en-kroko-2025-08-06.tar.bz2") },
            size_mb: 57,
            builtin: true,
        },
        SpeechEntry {
            id: "multi".into(),
            label: t!("Tiếng Việt / đa ngôn ngữ (Zipformer streaming)"),
            engine: Engine::Zipformer,
            langs: "vi,en,zh,ja,ru,th,id,ar".into(),
            source: Source::Archive {
                url: format!("{ASR}/sherpa-onnx-streaming-zipformer-ar_en_id_ja_ru_th_vi_zh-2025-02-10.tar.bz2"),
            },
            size_mb: 259,
            builtin: true,
        },
        SpeechEntry {
            id: "viet-asr".into(),
            label: t!("Tiếng Việt · viet-asr (Zipformer, có dấu câu)"),
            engine: Engine::ZipformerOffline,
            langs: "vi".into(),
            // github.com/dangvansam/viet-asr — Apache-2.0 (mã nguồn và model).
            source: hf(
                "dangvansam/viet-asr",
                &["int8/encoder.int8.onnx", "int8/decoder.int8.onnx", "int8/joiner.int8.onnx", "int8/tokens.txt"],
            ),
            size_mb: 82,
            builtin: true,
        },
        whisper("whisper-base", &t!("Whisper base (đa ngôn ngữ, nhẹ)"), "ggml-base.bin", 142),
        whisper("whisper-small", &t!("Whisper small (đa ngôn ngữ, chính xác hơn)"), "ggml-small.bin", 466),
        whisper(
            "whisper-large-v3-turbo",
            &t!("Whisper large-v3-turbo Q5 (chính xác nhất, nên dùng GPU)"),
            "ggml-large-v3-turbo-q5_0.bin",
            574,
        ),
    ]
}

fn whisper(id: &str, label: &str, file: &str, size_mb: u32) -> SpeechEntry {
    SpeechEntry {
        id: id.into(),
        label: label.into(),
        engine: Engine::Whisper,
        langs: "auto".into(),
        source: hf("ggerganov/whisper.cpp", &[file]),
        size_mb,
        builtin: true,
    }
}

/// Model VAD (Silero, định dạng ggml) dùng để cắt câu cho Whisper.
pub const VAD_URL: &str = "https://huggingface.co/ggml-org/whisper-vad/resolve/main/ggml-silero-v6.2.0.bin";

pub fn vad_path() -> PathBuf {
    models_dir().join("ggml-silero-v6.2.0.bin")
}

/// Silero VAD dạng ONNX cho sherpa-onnx (cắt câu cho Zipformer không streaming).
pub const SILERO_ONNX_URL: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/silero_vad.onnx";

pub fn silero_onnx_path() -> PathBuf {
    models_dir().join("silero_vad.onnx")
}

pub fn builtin_translation() -> Vec<TranslationEntry> {
    let pair = ["config.json", "model.bin", "shared_vocabulary.json", "source.spm", "target.spm"];
    vec![
        TranslationEntry {
            id: "opus-mt-en-vi".into(),
            label: t!("Opus-MT Anh → Việt"),
            kind: TranslateKind::Pair,
            src: Some("en".into()),
            tgt: Some("vi".into()),
            source: hf("dekthedev/opus-mt-en-vi-ct2-int8", &pair),
            size_mb: 74,
            builtin: true,
        },
        TranslationEntry {
            id: "opus-mt-vi-en".into(),
            label: t!("Opus-MT Việt → Anh"),
            kind: TranslateKind::Pair,
            src: Some("vi".into()),
            tgt: Some("en".into()),
            source: hf("gaudi/opus-mt-vi-en-ctranslate2", &pair),
            size_mb: 143,
            builtin: true,
        },
        TranslationEntry {
            id: "m2m100-418m".into(),
            label: t!("M2M100 418M (~100 ngôn ngữ)"),
            kind: TranslateKind::M2m100,
            src: None,
            tgt: None,
            source: hf(
                "jncraton/m2m100_418M-ct2-int8",
                &["config.json", "model.bin", "shared_vocabulary.json", "sentencepiece.bpe.model"],
            ),
            size_mb: 490,
            builtin: true,
        },
    ]
}

fn custom_path() -> PathBuf {
    models_dir().join("custom.json")
}

pub fn load_custom() -> Custom {
    std::fs::read_to_string(custom_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub fn save_custom(c: &Custom) -> std::io::Result<()> {
    std::fs::create_dir_all(models_dir())?;
    std::fs::write(custom_path(), serde_json::to_string_pretty(c).expect("serialize"))?;
    write_translate_registry()
}

pub fn speech_models() -> Vec<SpeechEntry> {
    let mut v = builtin_speech();
    v.extend(load_custom().speech);
    let routes = crate::ai_bridge::get();
    if let Some(r) = routes.stt {
        let (id, label, engine) = if routes.stt_realtime {
            (crate::ai_bridge::REALTIME_MODEL_ID, format!("AI API realtime · {}", r.name), Engine::ApiRealtime)
        } else {
            (crate::ai_bridge::API_MODEL_ID, format!("AI API · {}", r.name), Engine::Api)
        };
        v.push(SpeechEntry {
            id: id.into(),
            label,
            engine,
            langs: "auto".into(),
            source: Source::Local { path: String::new() },
            size_mb: 0,
            builtin: true,
        });
    }
    v
}

pub fn translation_models() -> Vec<TranslationEntry> {
    let mut v = builtin_translation();
    v.extend(load_custom().translation);
    v
}

/// Tìm model theo mã. Hai mã ảo của AI API (theo câu / realtime) trỏ về cùng mục đang dùng,
/// để đổi chế độ trong Cài đặt > AI API không làm mất lựa chọn model của cửa sổ phụ đề.
pub fn speech(id: &str) -> Option<SpeechEntry> {
    let virt = [crate::ai_bridge::API_MODEL_ID, crate::ai_bridge::REALTIME_MODEL_ID];
    speech_models()
        .into_iter()
        .find(|m| m.id == id || (virt.contains(&id) && virt.contains(&m.id.as_str())))
}

/// Mã đang dùng cho một mã model (đổi mã ảo AI API theo chế độ hiện tại).
pub fn resolve_speech_id(id: &str) -> String {
    speech(id).map(|m| m.id).unwrap_or_else(|| id.to_string())
}

/// Đọc metadata của file encoder ONNX để biết Zipformer streaming hay không.
///
/// Metadata (model_type, comment, decode_chunk_len...) nằm ở cuối file ONNX, nên chỉ cần đọc
/// phần đuôi. Model streaming của icefall luôn có `decode_chunk_len`; model offline thì không
/// (viet-asr còn ghi rõ "non-streaming"). Không đọc được metadata -> None.
pub fn detect_zipformer_offline(dir: &Path) -> Option<bool> {
    use std::io::{Read, Seek, SeekFrom};
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<PathBuf, Option<bool>>>> =
        std::sync::OnceLock::new();
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let n = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            n.starts_with("encoder") && n.ends_with(".onnx")
        })
        .collect();
    files.sort();
    let enc = files.iter().find(|p| p.to_string_lossy().contains("int8")).or(files.first())?.clone();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(v) = cache.lock().unwrap().get(&enc) {
        return *v;
    }
    let result = (|| {
        let mut f = std::fs::File::open(&enc).ok()?;
        let len = f.metadata().ok()?.len();
        let tail = len.min(512 * 1024);
        f.seek(SeekFrom::Start(len - tail)).ok()?;
        let mut buf = Vec::with_capacity(tail as usize);
        f.read_to_end(&mut buf).ok()?;
        let has = |needle: &[u8]| buf.windows(needle.len()).any(|w| w == needle);
        if has(b"non-streaming") || has(b"non_streaming") {
            Some(true)
        } else if has(b"decode_chunk_len") {
            Some(false)
        } else if has(b"model_type") {
            Some(true)
        } else {
            None
        }
    })();
    cache.lock().unwrap().insert(enc, result);
    result
}

impl SpeechEntry {
    /// Engine thật sự để chạy: Zipformer được tự nhận ra là streaming hay không (đọc metadata).
    pub fn engine(&self) -> Engine {
        match self.engine {
            Engine::Zipformer | Engine::ZipformerOffline if self.is_installed() => {
                match detect_zipformer_offline(&self.path()) {
                    Some(true) => Engine::ZipformerOffline,
                    Some(false) => Engine::Zipformer,
                    None => self.engine,
                }
            }
            e => e,
        }
    }

    pub fn path(&self) -> PathBuf {
        match &self.source {
            Source::Local { path } => PathBuf::from(path),
            _ => models_dir().join("speech").join(&self.id),
        }
    }

    pub fn is_installed(&self) -> bool {
        match self.engine {
            Engine::Zipformer | Engine::ZipformerOffline => is_speech_dir(&self.path()),
            Engine::Whisper => self.whisper_file().is_some(),
            Engine::Api | Engine::ApiRealtime => crate::ai_bridge::get().stt.is_some(),
        }
    }

    /// File model ggml của Whisper: chính đường dẫn (nếu là file) hoặc file .bin đầu tiên trong thư mục.
    pub fn whisper_file(&self) -> Option<PathBuf> {
        let p = self.path();
        if p.is_file() {
            return Some(p);
        }
        let mut bins: Vec<PathBuf> = std::fs::read_dir(&p)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|f| f.extension().is_some_and(|x| x == "bin"))
            .collect();
        bins.sort();
        bins.into_iter().next()
    }

    /// Model chỉ một ngôn ngữ: mọi câu là ngôn ngữ đó.
    pub fn single_lang(&self) -> Option<&str> {
        let l = self.langs.trim();
        (!l.contains(',') && l != "auto" && !l.is_empty()).then_some(l)
    }

    pub fn default_lang(&self) -> String {
        match self.langs.split(',').next().map(str::trim) {
            Some(l) if !l.is_empty() && l != "auto" => l.to_string(),
            _ => "en".into(),
        }
    }
}

/// Thư mục model streaming transducer của sherpa-onnx: tokens.txt + encoder/decoder/joiner *.onnx.
pub fn is_speech_dir(dir: &Path) -> bool {
    let has = |p: &str| {
        std::fs::read_dir(dir)
            .map(|r| {
                r.flatten().any(|e| {
                    let n = e.file_name().to_string_lossy().into_owned();
                    n.starts_with(p) && n.ends_with(".onnx")
                })
            })
            .unwrap_or(false)
    };
    dir.join("tokens.txt").exists() && has("encoder") && has("decoder") && has("joiner")
}

impl TranslationEntry {
    pub fn path(&self) -> PathBuf {
        match &self.source {
            Source::Local { path } => PathBuf::from(path),
            _ => translate_dir().join(&self.id),
        }
    }

    pub fn is_installed(&self) -> bool {
        is_translate_dir(&self.path())
    }

    pub fn handles(&self, src: &str, tgt: &str) -> bool {
        match self.kind {
            TranslateKind::Pair => self.src.as_deref() == Some(src) && self.tgt.as_deref() == Some(tgt),
            TranslateKind::M2m100 => true,
        }
    }
}

/// Thư mục model CTranslate2: model.bin + tokenizer sentencepiece.
pub fn is_translate_dir(dir: &Path) -> bool {
    dir.join("model.bin").exists() && dir.join("source.spm").exists() && dir.join("target.spm").exists()
}

/// Chọn model dịch cho cặp src -> tgt: ưu tiên model cặp riêng (nhanh), rồi model đa ngôn ngữ.
/// `installed_only`: chỉ xét model đã có trên máy.
pub fn pick_translation(src: &str, tgt: &str, installed_only: bool) -> Option<TranslationEntry> {
    let all = translation_models();
    let ok = |m: &&TranslationEntry| m.handles(src, tgt) && (!installed_only || m.is_installed());
    all.iter()
        .filter(ok)
        .find(|m| m.kind == TranslateKind::Pair)
        .or_else(|| all.iter().filter(ok).next())
        .cloned()
}

/// Danh mục cho tiến trình dịch: translate/registry.json (thư mục tuyệt đối + kiểu + cặp).
pub fn write_translate_registry() -> std::io::Result<()> {
    std::fs::create_dir_all(translate_dir())?;
    let list: Vec<serde_json::Value> = translation_models()
        .iter()
        .map(|m| {
            serde_json::json!({
                "id": m.id, "dir": m.path(), "kind": m.kind, "src": m.src, "tgt": m.tgt
            })
        })
        .collect();
    std::fs::write(translate_dir().join("registry.json"), serde_json::to_string_pretty(&list).expect("json"))
}

/// Ngôn ngữ đích cho phần dịch: (mã, tên hiển thị).
pub const TRANSLATE_TARGETS: &[(&str, &str)] = &[
    ("vi", "Tiếng Việt"),
    ("en", "English"),
    ("zh", "中文"),
    ("ja", "日本語"),
    ("ko", "한국어"),
    ("fr", "Français"),
    ("de", "Deutsch"),
    ("es", "Español"),
    ("ru", "Русский"),
    ("th", "ไทย"),
    ("id", "Bahasa Indonesia"),
];

/// Thư mục cũ (bản trước) -> vị trí mới, để không phải tải lại.
pub fn migrate_old_layout() {
    let root = models_dir();
    let old = [
        ("sherpa-onnx-streaming-zipformer-en-kroko-2025-08-06", "en"),
        ("sherpa-onnx-streaming-zipformer-ar_en_id_ja_ru_th_vi_zh-2025-02-10", "multi"),
    ];
    for (from, to) in old {
        let (a, b) = (root.join(from), root.join("speech").join(to));
        if a.exists() && !b.exists() {
            let _ = std::fs::create_dir_all(root.join("speech"));
            let _ = std::fs::rename(a, b);
        }
    }
    for (file, id) in [("ggml-base.bin", "whisper-base"), ("ggml-small.bin", "whisper-small")] {
        let (a, dir) = (root.join("whisper").join(file), root.join("speech").join(id));
        if a.exists() && !dir.exists() {
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::rename(a, dir.join(file));
        }
    }
    let _ = write_translate_registry();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_pair_before_multilingual() {
        let all = builtin_translation();
        assert!(all.iter().any(|m| m.handles("en", "vi") && m.kind == TranslateKind::Pair));
        assert!(all.iter().find(|m| m.id == "m2m100-418m").unwrap().handles("ja", "fr"));
        assert!(!all.iter().find(|m| m.id == "opus-mt-en-vi").unwrap().handles("vi", "en"));
    }

    #[test]
    fn custom_json_roundtrip() {
        let c = Custom {
            speech: vec![SpeechEntry {
                id: "c1".into(),
                label: "Của tôi".into(),
                engine: Engine::Zipformer,
                langs: "ko".into(),
                source: Source::Local { path: "/tmp/x".into() },
                size_mb: 0,
                builtin: false,
            }],
            translation: vec![],
        };
        let back: Custom = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(back.speech[0].source, c.speech[0].source);
        assert_eq!(back.speech[0].single_lang(), Some("ko"));
    }
}
