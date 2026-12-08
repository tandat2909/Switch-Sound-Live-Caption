//! Trang "Mô hình AI": bộ xử lý (CPU / GPU Vulkan), danh sách model, tải / xoá / thêm model.

use std::cell::RefCell;
use std::collections::HashMap;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use switch_sound_caption::asr::{self, Compute};
use switch_sound_caption::models::{self as catalog, Engine, SpeechEntry, Source, TranslateKind, TranslationEntry};
use switch_sound_caption::{download, gpu};

use crate::commands::SharedConfig;
use crate::{AppWindow, ModelRow};

/// Tiến độ tải: id -> (phần trăm, lỗi)
#[derive(Default, Clone)]
struct Job {
    progress: i32,
    error: String,
    busy: bool,
}

thread_local! {
    static JOBS: RefCell<HashMap<String, Job>> = RefCell::new(HashMap::new());
}

fn default_threads() -> u32 {
    let n = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(2);
    (n / 2).clamp(1, 4)
}

/// Áp cấu hình bộ xử lý cho bộ nhận dạng.
pub fn apply_compute(config: &SharedConfig) {
    let c = config.lock().unwrap();
    let threads = c.cpu_threads.unwrap_or_else(default_threads) as i32;
    let gpu = c.compute_device.as_deref() == Some("gpu") && gpu::any_vulkan_gpu();
    asr::set_compute(Compute { threads, provider: if gpu { "gpu".into() } else { "cpu".into() } });
}

fn gpu_text(selected_gpu: bool) -> (String, bool) {
    let gpus = gpu::detect();
    let usable = gpu::vulkan_loader() && gpus.iter().any(|g| g.vulkan);
    let list: Vec<String> = gpus
        .iter()
        .map(|g| {
            let state = if g.vulkan && gpu::vulkan_loader() { "Vulkan ✓".to_string() } else { "không dùng được".to_string() };
            let note = if g.note.is_empty() { String::new() } else { format!(" — {}", g.note) };
            format!("{} ({}): {state}{note}", g.vendor, g.driver)
        })
        .collect();
    let mut t = if list.is_empty() { "Không tìm thấy card đồ hoạ.".to_string() } else { list.join(" · ") };
    t.push_str(". GPU dùng cho Whisper (mọi hãng card, không cần CUDA); Zipformer và dịch luôn chạy CPU.");
    if selected_gpu && !usable {
        t.push_str(" Máy này chưa có GPU Vulkan dùng được nên đang chạy CPU.");
    }
    (t, usable)
}

fn speech_row(m: &SpeechEntry) -> ModelRow {
    let job = JOBS.with(|j| j.borrow().get(&m.id).cloned()).unwrap_or_default();
    let engine = match m.engine {
        Engine::Zipformer => "Zipformer streaming · CPU",
        Engine::Whisper => "Whisper · CPU hoặc GPU (Vulkan)",
    };
    let langs = if m.langs == "auto" { "tự nhận diện ngôn ngữ".to_string() } else { format!("ngôn ngữ: {}", m.langs) };
    ModelRow {
        id: m.id.as_str().into(),
        kind: "speech".into(),
        label: m.label.as_str().into(),
        detail: format!("{engine} · {langs} · {}", size_text(m.size_mb, m.is_installed(), &m.source)).into(),
        installed: m.is_installed(),
        builtin: m.builtin,
        busy: job.busy,
        progress: job.progress,
        error: job.error.into(),
    }
}

fn translate_row(m: &TranslationEntry) -> ModelRow {
    let job = JOBS.with(|j| j.borrow().get(&m.id).cloned()).unwrap_or_default();
    let what = match m.kind {
        TranslateKind::Pair => format!(
            "dịch {} → {}",
            m.src.as_deref().unwrap_or("?"),
            m.tgt.as_deref().unwrap_or("?")
        ),
        TranslateKind::M2m100 => "đa ngôn ngữ".to_string(),
    };
    ModelRow {
        id: m.id.as_str().into(),
        kind: "translate".into(),
        label: m.label.as_str().into(),
        detail: format!("CTranslate2 · CPU · {what} · {}", size_text(m.size_mb, m.is_installed(), &m.source)).into(),
        installed: m.is_installed(),
        builtin: m.builtin,
        busy: job.busy,
        progress: job.progress,
        error: job.error.into(),
    }
}

fn size_text(mb: u32, installed: bool, src: &Source) -> String {
    match (installed, src) {
        (_, Source::Local { path }) => format!("thư mục {path}"),
        (true, _) => if mb > 0 { format!("đã cài ({mb} MB)") } else { "đã cài".into() },
        (false, _) => if mb > 0 { format!("chưa tải ({mb} MB)") } else { "chưa tải".into() },
    }
}

/// Vẽ lại danh sách model và phần bộ xử lý.
pub fn refresh(ui: &AppWindow, config: &SharedConfig) {
    let speech: Vec<ModelRow> = catalog::speech_models().iter().map(speech_row).collect();
    let tr: Vec<ModelRow> = catalog::translation_models().iter().map(translate_row).collect();
    ui.set_speech_models(ModelRc::new(VecModel::from(speech)));
    ui.set_translate_models(ModelRc::new(VecModel::from(tr)));
    let c = config.lock().unwrap();
    let dev = c.compute_device.clone().unwrap_or_else(|| "cpu".into());
    let (text, usable) = gpu_text(dev == "gpu");
    ui.set_compute_device(dev.into());
    ui.set_gpu_text(text.into());
    ui.set_gpu_available(usable);
    ui.set_cpu_threads(c.cpu_threads.unwrap_or_else(default_threads) as i32);
    ui.set_max_threads(std::thread::available_parallelism().map(|n| n.get() as i32).unwrap_or(4));
}

fn set_job(id: &str, job: Option<Job>) {
    JOBS.with(|j| {
        let mut j = j.borrow_mut();
        match job {
            Some(x) => j.insert(id.to_string(), x),
            None => j.remove(id),
        };
    });
}

fn start_download(ui: &AppWindow, config: &SharedConfig, id: String) {
    if JOBS.with(|j| j.borrow().get(&id).is_some_and(|x| x.busy)) {
        return;
    }
    set_job(&id, Some(Job { progress: 0, error: String::new(), busy: true }));
    refresh(ui, config);
    let weak = ui.as_weak();
    let cfg = config.clone();
    std::thread::spawn(move || {
        let report = |pct: i32| {
            let (w, c, id) = (weak.clone(), cfg.clone(), id.clone());
            let _ = slint::invoke_from_event_loop(move || {
                set_job(&id, Some(Job { progress: pct, error: String::new(), busy: true }));
                if let Some(ui) = w.upgrade() {
                    refresh(&ui, &c);
                }
            });
        };
        let mut last = -1;
        let mut progress = |done: u64, total: u64| {
            let pct = if total > 0 { (done * 100 / total) as i32 } else { -1 };
            if pct != last {
                last = pct;
                report(pct);
            }
        };
        let result = if let Some(m) = catalog::speech(&id) {
            let r = download::speech(&m, &mut progress);
            // Whisper cần thêm model VAD (nhỏ).
            if r.is_ok() && m.engine == Engine::Whisper && !catalog::vad_path().exists() {
                download::file(catalog::VAD_URL, &catalog::vad_path())
            } else {
                r
            }
        } else if let Some(m) = catalog::translation_models().into_iter().find(|m| m.id == id) {
            download::translation(&m, &mut progress)
        } else {
            Err("không có model này".into())
        };
        let (w, c) = (weak.clone(), cfg.clone());
        let _ = slint::invoke_from_event_loop(move || {
            match result {
                Ok(()) => set_job(&id, None),
                Err(e) => set_job(&id, Some(Job { progress: 0, error: format!("Lỗi: {e}"), busy: false })),
            }
            if let Some(ui) = w.upgrade() {
                refresh(&ui, &c);
            }
        });
    });
}

fn delete_files(id: &str) -> Result<(), String> {
    if let Some(m) = catalog::speech(id) {
        return download::remove_files(&m.source, &m.path());
    }
    if let Some(m) = catalog::translation_models().into_iter().find(|m| m.id == id) {
        return download::remove_files(&m.source, &m.path());
    }
    Ok(())
}

fn slug(name: &str) -> String {
    let base: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() % 100_000)
        .unwrap_or(0);
    format!("custom-{}-{stamp}", if base.is_empty() { "model".into() } else { base })
}

/// Thêm model do người dùng nhập. Chạy ở luồng nền (có thể cần hỏi Hugging Face).
fn add_model(kind: &str, name: &str, source: &str, langs: &str) -> Result<String, String> {
    let (name, source, langs) = (name.trim(), source.trim(), langs.trim());
    if name.is_empty() {
        return Err("Nhập tên model".into());
    }
    if source.is_empty() {
        return Err("Nhập nguồn model (URL, repo Hugging Face hoặc thư mục)".into());
    }
    let is_url = source.starts_with("http://") || source.starts_with("https://");
    let is_path = source.starts_with('/') || source.starts_with('~');
    let path = source.replacen('~', &std::env::var("HOME").unwrap_or_default(), 1);
    let id = slug(name);
    let mut custom = catalog::load_custom();

    match kind {
        "zipformer" | "whisper" => {
            let engine = if kind == "whisper" { Engine::Whisper } else { Engine::Zipformer };
            let src = if is_url {
                if engine == Engine::Whisper && source.ends_with(".bin") {
                    Source::File { url: source.into() }
                } else {
                    Source::Archive { url: source.into() }
                }
            } else if is_path {
                Source::Local { path: path.clone() }
            } else if let (Some((repo, file)), Engine::Whisper) = (source.split_once(':'), engine) {
                Source::Hf { repo: repo.into(), files: vec![file.into()] }
            } else {
                return Err("Nguồn không hợp lệ: dùng URL, đường dẫn thư mục/file, hoặc repo:file.bin".into());
            };
            let entry = SpeechEntry {
                id: id.clone(),
                label: name.into(),
                engine,
                langs: if langs.is_empty() { "auto".into() } else { langs.replace(' ', "") },
                source: src,
                size_mb: 0,
                builtin: false,
            };
            if let Source::Local { .. } = entry.source {
                if !entry.is_installed() {
                    return Err(match engine {
                        Engine::Zipformer => "Thư mục phải có tokens.txt và encoder/decoder/joiner *.onnx".into(),
                        Engine::Whisper => "Cần file ggml .bin của Whisper (hoặc thư mục chứa nó)".into(),
                    });
                }
            }
            custom.speech.push(entry);
        }
        "translate" => {
            let (kind, src_l, tgt_l) = match langs.split_once('-') {
                Some((a, b)) if !a.is_empty() && !b.is_empty() => {
                    (TranslateKind::Pair, Some(a.trim().to_string()), Some(b.trim().to_string()))
                }
                _ if langs.is_empty() => (TranslateKind::M2m100, None, None),
                _ => return Err("Ngôn ngữ dạng en-ja, hoặc để trống cho model đa ngôn ngữ".into()),
            };
            let (src, size) = if is_url {
                (Source::Archive { url: source.into() }, 0)
            } else if is_path {
                (Source::Local { path: path.clone() }, 0)
            } else if source.contains('/') {
                let (files, bytes) = download::hf_list_files(source)?;
                (Source::Hf { repo: source.into(), files }, (bytes / 1_000_000) as u32)
            } else {
                return Err("Nguồn không hợp lệ: repo Hugging Face (user/repo), URL gói nén hoặc thư mục".into());
            };
            let entry = TranslationEntry {
                id: id.clone(),
                label: name.into(),
                kind,
                src: src_l,
                tgt: tgt_l,
                source: src,
                size_mb: size,
                builtin: false,
            };
            if let Source::Local { path } = &entry.source {
                download::translation(&entry, &mut |_, _| {})
                    .map_err(|e| format!("Thư mục {path}: {e}"))?;
            }
            custom.translation.push(entry);
        }
        _ => return Err("Loại model không hợp lệ".into()),
    }
    catalog::save_custom(&custom).map_err(|e| e.to_string())?;
    Ok(id)
}

pub fn setup(ui: &AppWindow, config: SharedConfig) {
    apply_compute(&config);
    refresh(ui, &config);

    let (w, c) = (ui.as_weak(), config.clone());
    ui.on_model_download(move |id| {
        if let Some(ui) = w.upgrade() {
            start_download(&ui, &c, id.into());
        }
    });
    let (w, c) = (ui.as_weak(), config.clone());
    ui.on_model_delete(move |id| {
        let r = delete_files(&id);
        set_job(&id, r.err().map(|e| Job { progress: 0, error: format!("Lỗi: {e}"), busy: false }));
        if let Some(ui) = w.upgrade() {
            refresh(&ui, &c);
        }
    });
    let (w, c) = (ui.as_weak(), config.clone());
    ui.on_model_remove(move |id| {
        let _ = delete_files(&id);
        let mut custom = catalog::load_custom();
        custom.speech.retain(|m| m.id != id.as_str());
        custom.translation.retain(|m| m.id != id.as_str());
        let _ = catalog::save_custom(&custom);
        set_job(&id, None);
        if let Some(ui) = w.upgrade() {
            refresh(&ui, &c);
        }
    });
    let (w, c) = (ui.as_weak(), config.clone());
    ui.on_set_compute_device(move |dev| {
        {
            let mut cfg = c.lock().unwrap();
            cfg.compute_device = Some(dev.to_string());
            let _ = cfg.save();
        }
        apply_compute(&c);
        if let Some(ui) = w.upgrade() {
            refresh(&ui, &c);
        }
    });
    let (w, c) = (ui.as_weak(), config.clone());
    ui.on_set_cpu_threads(move |n| {
        {
            let mut cfg = c.lock().unwrap();
            cfg.cpu_threads = Some(n.max(1) as u32);
            let _ = cfg.save();
        }
        apply_compute(&c);
        if let Some(ui) = w.upgrade() {
            ui.set_cpu_threads(n.max(1));
        }
    });
    let (w, c) = (ui.as_weak(), config.clone());
    ui.on_add_model(move |kind, name, source, langs| {
        if let Some(ui) = w.upgrade() {
            ui.set_add_error(false);
            ui.set_add_message("Đang kiểm tra...".into());
        }
        let (kind, name, source, langs) = (kind.to_string(), name.to_string(), source.to_string(), langs.to_string());
        let (w, c) = (w.clone(), c.clone());
        std::thread::spawn(move || {
            let r = add_model(&kind, &name, &source, &langs);
            let _ = slint::invoke_from_event_loop(move || {
                let Some(ui) = w.upgrade() else { return };
                match r {
                    Ok(_) => {
                        ui.set_add_error(false);
                        ui.set_add_message(SharedString::from(format!("Đã thêm «{name}». Bấm Tải về nếu cần.")));
                    }
                    Err(e) => {
                        ui.set_add_error(true);
                        ui.set_add_message(e.into());
                    }
                }
                refresh(&ui, &c);
            });
        });
    });
}
