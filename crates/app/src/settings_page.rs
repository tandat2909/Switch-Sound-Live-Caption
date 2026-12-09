//! Trang "Cài đặt": bộ xử lý (CPU / GPU Vulkan), thư mục lưu trữ, danh sách model,
//! tải / xoá / thêm model (chọn thư mục / file bằng hộp thoại của hệ thống).

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use switch_sound_caption::asr::{self, Compute};
use switch_sound_caption::models::{self as catalog, Engine, SpeechEntry, Source, TranslateKind, TranslationEntry};
use switch_sound_caption::transcript::default_save_dir;
use switch_sound_caption::whisper::{self, WhisperGpu};
use switch_sound_caption::{download, gpu};

use switch_sound_core::t;

use crate::captions;
use crate::commands::SharedConfig;
use crate::{AppWindow, GpuRow, ModelRow};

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

/// Các GPU mà tiến trình Whisper thấy (`switch-sound-whisper --list-gpus`), đọc một lần ở luồng nền.
/// Chưa đọc xong thì `None`. macOS không dùng (Metal chỉ có một GPU).
static WHISPER_GPUS: OnceLock<Vec<WhisperGpu>> = OnceLock::new();

/// Áp cấu hình bộ xử lý cho bộ nhận dạng.
pub fn apply_compute(config: &SharedConfig) {
    let c = config.lock().unwrap();
    let threads = c.cpu_threads.unwrap_or_else(default_threads) as i32;
    let gpu = c.compute_device.as_deref() == Some("gpu") && gpu::any_vulkan_gpu();
    // Card đã chọn theo tên -> số thứ tự hiện tại; không còn card đó (hoặc chưa đọc xong danh sách) thì tự chọn.
    let gpu_device = c
        .gpu_name
        .as_deref()
        .and_then(|name| WHISPER_GPUS.get()?.iter().find(|g| g.name == name).map(|g| g.index));
    asr::set_compute(Compute { threads, provider: if gpu { "gpu".into() } else { "cpu".into() }, gpu_device });
}

/// Card tự chọn khi người dùng để "Tự động": card rời chạy Vulkan, rồi CUDA, rồi card đầu tiên
/// (cùng quy tắc và lý do với `auto_gpu` của `switch-sound-whisper`).
fn auto_gpu(list: &[WhisperGpu]) -> Option<&WhisperGpu> {
    list.iter()
        .find(|g| g.discrete && !g.cuda)
        .or_else(|| list.iter().find(|g| g.cuda))
        .or(list.first())
}

fn gpu_ready(g: &WhisperGpu) -> String {
    if g.cuda {
        t!("CUDA sẵn sàng")
    } else {
        t!("Vulkan sẵn sàng")
    }
}

fn gpu_kind(g: &WhisperGpu) -> String {
    if g.discrete {
        t!("card rời")
    } else {
        t!("card tích hợp")
    }
}

/// Dòng GPU trên trang Cài đặt. Có danh sách từ tiến trình Whisper thì mỗi card một dòng chọn được,
/// thêm dòng "Tự động" ở đầu; không có (macOS, chưa đọc xong, lỗi) thì hiện như cũ, không chọn được.
fn gpu_rows(selected: Option<&str>) -> (Vec<GpuRow>, bool) {
    let loader = gpu::vulkan_loader();
    if let Some(list) = WHISPER_GPUS.get().filter(|l| loader && !l.is_empty()) {
        // Tên đã lưu không còn trong danh sách (card bị tháo, gỡ gói CUDA) thì coi như "Tự động".
        let selected = selected.filter(|s| list.iter().any(|g| g.name == *s));
        let auto = auto_gpu(list);
        let mut rows = vec![GpuRow {
            id: "".into(),
            name: t!("Tự động").into(),
            ok: true,
            status: auto.map(gpu_ready).unwrap_or_default().into(),
            note: auto.map(|g| format!("→ {}", g.name)).unwrap_or_default().into(),
            selectable: true,
            selected: selected.is_none(),
        }];
        rows.extend(list.iter().map(|g| GpuRow {
            id: g.name.as_str().into(),
            name: g.name.as_str().into(),
            ok: true,
            status: gpu_ready(g).into(),
            note: gpu_kind(g).into(),
            selectable: true,
            selected: selected == Some(g.name.as_str()),
        }));
        return (rows, true);
    }
    let gpus = gpu::detect();
    let usable = loader && gpus.iter().any(|g| g.vulkan);
    let rows = gpus
        .iter()
        .map(|g| {
            let ok = g.vulkan && loader;
            GpuRow {
                id: "".into(),
                name: format!("{} · {}", g.vendor, g.driver).into(),
                ok,
                status: if !ok {
                    t!("Không dùng được")
                } else if cfg!(target_os = "macos") {
                    t!("Metal sẵn sàng")
                } else {
                    t!("Vulkan sẵn sàng")
                }
                .into(),
                note: g.note.into(),
                selectable: false,
                selected: false,
            }
        })
        .collect();
    (rows, usable)
}

/// "vi,en,zh,ja,ru" -> "VI, EN, ZH +2"
fn langs_text(langs: &str) -> String {
    if langs == "auto" {
        return t!("Tự nhận diện");
    }
    let all: Vec<String> = langs.split(',').filter(|l| !l.is_empty()).map(|l| l.trim().to_uppercase()).collect();
    let mut t = all.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
    if all.len() > 3 {
        t.push_str(&format!(" +{}", all.len() - 3));
    }
    t
}

fn speech_row(m: &SpeechEntry) -> ModelRow {
    let job = JOBS.with(|j| j.borrow().get(&m.id).cloned()).unwrap_or_default();
    let (engine, hw) = match m.engine() {
        Engine::Zipformer => ("Zipformer".to_string(), "CPU"),
        Engine::Whisper => ("Whisper".to_string(), "CPU · GPU"),
        Engine::ZipformerOffline => (t!("Zipformer · theo câu"), "CPU"),
        Engine::Api => ("AI API".to_string(), "Cloud"),
        Engine::ApiRealtime => ("AI API realtime".to_string(), "Cloud"),
    };
    ModelRow {
        id: m.id.as_str().into(),
        kind: "speech".into(),
        label: m.label.as_str().into(),
        engine: engine.into(),
        hw: hw.into(),
        langs: langs_text(&m.langs).into(),
        size: size_text(m.size_mb, m.is_installed(), &m.source).into(),
        installed: m.is_installed(),
        builtin: m.builtin,
        local: matches!(m.source, Source::Local { .. }),
        busy: job.busy,
        progress: job.progress,
        error: job.error.into(),
    }
}

fn translate_row(m: &TranslationEntry) -> ModelRow {
    let job = JOBS.with(|j| j.borrow().get(&m.id).cloned()).unwrap_or_default();
    let langs = match m.kind {
        TranslateKind::Pair => format!(
            "{} → {}",
            m.src.as_deref().unwrap_or("?").to_uppercase(),
            m.tgt.as_deref().unwrap_or("?").to_uppercase()
        ),
        TranslateKind::M2m100 => t!("Đa ngôn ngữ"),
    };
    ModelRow {
        id: m.id.as_str().into(),
        kind: "translate".into(),
        label: m.label.as_str().into(),
        engine: "CTranslate2".into(),
        hw: "CPU".into(),
        langs: langs.into(),
        size: size_text(m.size_mb, m.is_installed(), &m.source).into(),
        installed: m.is_installed(),
        builtin: m.builtin,
        local: matches!(m.source, Source::Local { .. }),
        busy: job.busy,
        progress: job.progress,
        error: job.error.into(),
    }
}

fn size_text(mb: u32, installed: bool, src: &Source) -> String {
    match (installed, src) {
        (_, Source::Local { path }) => t!("Trên máy · {}", path),
        (true, _) => if mb > 0 { t!("Đã cài · {} MB", mb) } else { t!("Đã cài") },
        (false, _) => if mb > 0 { t!("Chưa tải · {} MB", mb) } else { t!("Chưa tải") },
    }
}

fn dir_size(p: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(p) else { return 0 };
    rd.flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => dir_size(&e.path()),
            Ok(t) if t.is_file() => e.metadata().map(|m| m.len()).unwrap_or(0),
            _ => 0,
        })
        .sum()
}

fn human_size(bytes: u64) -> String {
    let mb = bytes as f64 / 1_000_000.0;
    if mb >= 1000.0 { format!("{:.1} GB", mb / 1000.0) } else { format!("{mb:.0} MB") }
}

/// Thư mục lưu phụ đề (theo cài đặt, mặc định ~/Documents/Switch Sound).
pub fn save_dir(config: &SharedConfig) -> PathBuf {
    config
        .lock()
        .unwrap()
        .caption_save_dir
        .as_ref()
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(default_save_dir)
}

/// Mở thư mục (hoặc thư mục chứa file) bằng trình quản lý file.
pub fn open_path(p: &Path) {
    let dir = if p.is_file() { p.parent().unwrap_or(p).to_path_buf() } else { p.to_path_buf() };
    let _ = std::fs::create_dir_all(&dir);
    if let Err(e) = opener::open(&dir) {
        eprintln!("không mở được {}: {e}", dir.display());
    }
}

/// Hộp thoại chọn thư mục / file của hệ thống. Ok(None) = người dùng huỷ.
/// Chạy ở luồng nền (hộp thoại chặn tới khi người dùng chọn xong).
fn pick_path(directory: bool, title: &str, start: &Path) -> Result<Option<String>, String> {
    // Linux: hộp thoại qua xdg-desktop-portal (không cần GTK). Máy không có portal
    // FileChooser thì dùng zenity như trước.
    #[cfg(target_os = "linux")]
    if !portal_file_chooser() {
        return pick_path_zenity(directory, title, start);
    }
    let dialog = rfd::FileDialog::new().set_title(title).set_directory(start);
    let picked = if directory {
        dialog.pick_folder()
    } else {
        dialog.add_filter("Model ggml (*.bin)", &["bin"]).add_filter(&t!("Tất cả"), &["*"]).pick_file()
    };
    Ok(picked.map(|p| p.to_string_lossy().into_owned()))
}

/// Có dịch vụ org.freedesktop.portal.FileChooser trên session bus không.
/// Chỉ nhớ kết quả "có" (không tạo kết nối D-Bus mỗi lần mở hộp thoại); kết nối kiểm tra
/// được đóng ngay sau khi hỏi.
#[cfg(target_os = "linux")]
fn portal_file_chooser() -> bool {
    static AVAILABLE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    if AVAILABLE.get().is_some() {
        return true;
    }
    let check = || -> zbus::Result<()> {
        let conn = zbus::blocking::Connection::session()?;
        let props = zbus::blocking::fdo::PropertiesProxy::builder(&conn)
            .destination("org.freedesktop.portal.Desktop")?
            .path("/org/freedesktop/portal/desktop")?
            .build()?;
        let iface = zbus::names::InterfaceName::from_static_str("org.freedesktop.portal.FileChooser")?;
        props.get(iface, "version")?;
        Ok(())
    };
    let ok = check().is_ok();
    if ok {
        let _ = AVAILABLE.set(());
    }
    ok
}

/// Dự phòng trên Linux khi không có portal: hộp thoại zenity.
#[cfg(target_os = "linux")]
fn pick_path_zenity(directory: bool, title: &str, start: &Path) -> Result<Option<String>, String> {
    let mut cmd = std::process::Command::new("zenity");
    cmd.arg("--file-selection").arg(format!("--title={title}"));
    if directory {
        cmd.arg("--directory");
    } else {
        cmd.arg("--file-filter=Model ggml (*.bin) | *.bin").arg(format!("--file-filter={} | *", t!("Tất cả")));
    }
    cmd.arg(format!("--filename={}/", start.display()));
    let out = cmd.output().map_err(|_| t!("Cần cài zenity để mở hộp thoại chọn thư mục (sudo apt install zenity)"))?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Ok((out.status.success() && !s.is_empty()).then_some(s))
}

fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

/// Vẽ lại danh sách model, bộ xử lý và thư mục lưu trữ.
pub fn refresh(ui: &AppWindow, config: &SharedConfig) {
    // Mục "AI API" ảo được quản lý ở tab AI API, không hiện trong danh sách model trên máy.
    let speech: Vec<ModelRow> =
        catalog::speech_models().iter().filter(|m| !matches!(m.engine, Engine::Api | Engine::ApiRealtime)).map(speech_row).collect();
    let tr: Vec<ModelRow> = catalog::translation_models().iter().map(translate_row).collect();
    ui.set_speech_installed(speech.iter().filter(|m| m.installed).count().to_string().into());
    ui.set_translate_installed(tr.iter().filter(|m| m.installed).count().to_string().into());
    ui.set_speech_models(ModelRc::new(VecModel::from(speech)));
    ui.set_translate_models(ModelRc::new(VecModel::from(tr)));

    let gpu_name = config.lock().unwrap().gpu_name.clone();
    let (gpus, usable) = gpu_rows(gpu_name.as_deref());
    ui.set_gpus(ModelRc::new(VecModel::from(gpus)));
    ui.set_gpu_available(usable);

    let models = catalog::models_dir();
    ui.set_models_dir(models.to_string_lossy().into_owned().into());
    ui.set_models_size(t!("{} đã dùng", human_size(dir_size(&models))).into());
    ui.set_save_dir(save_dir(config).to_string_lossy().into_owned().into());

    let c = config.lock().unwrap();
    ui.set_save_dir_custom(c.caption_save_dir.as_deref().is_some_and(|d| !d.is_empty()));
    ui.set_compute_device(c.compute_device.clone().unwrap_or_else(|| "cpu".into()).into());
    ui.set_cpu_threads(c.cpu_threads.unwrap_or_else(default_threads) as i32);
    ui.set_max_threads(std::thread::available_parallelism().map(|n| n.get() as i32).unwrap_or(4));
}

// ---------------------------------------------------------------------------
// Kiểu phụ đề nổi
// ---------------------------------------------------------------------------

thread_local! {
    /// Mọi họ phông trên máy (đọc một lần).
    static ALL_FONTS: RefCell<Vec<SharedString>> = const { RefCell::new(Vec::new()) };
}

/// Mọi họ phông đã cài (fontdb đọc thư mục phông của hệ thống), phông đi kèm app đứng đầu.
/// Đọc file phông nên chạy ở luồng nền.
fn system_fonts() -> Vec<String> {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    // Mỗi phông có thể có nhiều tên (bản địa hoá): fontdb đặt tên tiếng Anh đầu tiên.
    let mut names: Vec<String> = db
        .faces()
        .filter_map(|f| f.families.first())
        .map(|(n, _)| n.trim().to_string())
        .filter(|n| !n.is_empty() && n != "Be Vietnam Pro")
        .collect();
    names.sort();
    names.dedup();
    names.sort_by_key(|n| n.to_lowercase());
    std::iter::once("Be Vietnam Pro".to_string()).chain(names).collect()
}

fn filter_fonts(ui: &AppWindow, query: &str) {
    let q = query.trim().to_lowercase();
    let list: Vec<SharedString> = ALL_FONTS.with(|f| {
        f.borrow().iter().filter(|n| q.is_empty() || n.to_lowercase().contains(&q)).cloned().collect()
    });
    ui.set_cap_fonts(ModelRc::new(VecModel::from(list)));
}

fn refresh_style(ui: &AppWindow, config: &SharedConfig) {
    let st = config.lock().unwrap().caption_style.clone();
    let d = switch_sound_core::CaptionStyle::default();
    let col = |v: &str, dv: &str| captions::hex_color(v, captions::hex_color(dv, slint::Color::default()));
    ui.set_cap_font_size(st.font_size.clamp(9, 56) as i32);
    ui.set_cap_font(st.font_family.as_str().into());
    ui.set_cap_text(col(&st.text_color, &d.text_color));
    ui.set_cap_tr(col(&st.translation_color, &d.translation_color));
    ui.set_cap_bg(col(&st.background, &d.background));
    ui.set_cap_opacity(st.background_opacity.min(100) as i32);
    ui.set_cap_lines(st.max_lines.clamp(1, 4) as i32);
}

/// Đổi kiểu phụ đề: lưu cấu hình, áp ngay cho phụ đề nổi đang mở, vẽ lại trang.
fn update_style(ui: &AppWindow, config: &SharedConfig, f: impl FnOnce(&mut switch_sound_core::CaptionStyle)) {
    {
        let mut cfg = config.lock().unwrap();
        f(&mut cfg.caption_style);
        let _ = cfg.save();
    }
    captions::restyle();
    refresh_style(ui, config);
}

fn setup_style(ui: &AppWindow, config: &SharedConfig) {
    let w = ui.as_weak();
    std::thread::spawn(move || {
        let fonts = system_fonts();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = w.upgrade() else { return };
            ui.set_cap_fonts_total(fonts.len() as i32);
            ALL_FONTS.with(|f| *f.borrow_mut() = fonts.into_iter().map(SharedString::from).collect());
            filter_fonts(&ui, &ui.get_cap_font_query());
        });
    });
    let w = ui.as_weak();
    ui.on_cap_font_search(move |q| {
        if let Some(ui) = w.upgrade() {
            filter_fonts(&ui, &q);
        }
    });
    refresh_style(ui, config);
    let (w, c) = (ui.as_weak(), config.clone());
    captions::init_style(config.clone(), move || {
        if let Some(ui) = w.upgrade() {
            refresh_style(&ui, &c);
        }
    });

    macro_rules! on {
        ($setter:ident, |$st:ident, $v:ident| $body:expr) => {{
            let (w, c) = (ui.as_weak(), config.clone());
            ui.$setter(move |$v| {
                if let Some(ui) = w.upgrade() {
                    update_style(&ui, &c, |$st| $body);
                }
            });
        }};
    }
    on!(on_set_cap_font_size, |st, v| st.font_size = v.clamp(9, 56) as u32);
    on!(on_set_cap_font, |st, v| st.font_family = v.to_string());
    on!(on_set_cap_text, |st, v| st.text_color = captions::color_hex(v));
    on!(on_set_cap_tr, |st, v| st.translation_color = captions::color_hex(v));
    on!(on_set_cap_bg, |st, v| st.background = captions::color_hex(v));
    on!(on_set_cap_opacity, |st, v| st.background_opacity = v.clamp(0, 100) as u32);
    on!(on_set_cap_lines, |st, v| st.max_lines = v.clamp(1, 4) as u32);
    let (w, c) = (ui.as_weak(), config.clone());
    ui.on_reset_cap_style(move || {
        if let Some(ui) = w.upgrade() {
            update_style(&ui, &c, |st| *st = switch_sound_core::CaptionStyle::default());
        }
    });
}

fn model_path(id: &str) -> Option<PathBuf> {
    if let Some(m) = catalog::speech(id) {
        return Some(m.whisper_file().unwrap_or_else(|| m.path()));
    }
    catalog::translation_models().into_iter().find(|m| m.id == id).map(|m| m.path())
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
            } else if r.is_ok() && m.engine() == Engine::ZipformerOffline && !catalog::silero_onnx_path().exists() {
                download::file(catalog::SILERO_ONNX_URL, &catalog::silero_onnx_path())
            } else {
                r
            }
        } else if let Some(m) = catalog::translation_models().into_iter().find(|m| m.id == id) {
            download::translation(&m, &mut progress)
        } else {
            Err(t!("không có model này"))
        };
        let (w, c) = (weak.clone(), cfg.clone());
        let _ = slint::invoke_from_event_loop(move || {
            match result {
                Ok(()) => set_job(&id, None),
                Err(e) => set_job(&id, Some(Job { progress: 0, error: t!("Lỗi: {}", e), busy: false })),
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
        return Err(t!("Nhập tên model"));
    }
    if source.is_empty() {
        return Err(t!("Nhập nguồn model (URL, repo Hugging Face hoặc thư mục)"));
    }
    let is_url = source.starts_with("http://") || source.starts_with("https://");
    let is_path = source.starts_with('/') || source.starts_with('~');
    let path = source.replacen('~', &dirs::home_dir().unwrap_or_default().to_string_lossy(), 1);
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
                return Err(t!("Nguồn không hợp lệ: dùng URL, đường dẫn thư mục/file, hoặc repo:file.bin"));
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
            let mut entry = entry;
            if let Source::Local { .. } = entry.source {
                // Thư mục trên máy: đọc metadata để biết Zipformer streaming hay theo câu.
                if engine == Engine::Zipformer && entry.engine() == Engine::ZipformerOffline {
                    entry.engine = Engine::ZipformerOffline;
                }
                if !entry.is_installed() {
                    return Err(match engine {
                        Engine::Zipformer | Engine::ZipformerOffline => {
                            t!("Thư mục phải có tokens.txt và encoder/decoder/joiner *.onnx")
                        }
                        Engine::Whisper | Engine::Api | Engine::ApiRealtime => t!("Cần file ggml .bin của Whisper (hoặc thư mục chứa nó)"),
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
                _ => return Err(t!("Ngôn ngữ dạng en-ja, hoặc để trống cho model đa ngôn ngữ")),
            };
            let (src, size) = if is_url {
                (Source::Archive { url: source.into() }, 0)
            } else if is_path {
                (Source::Local { path: path.clone() }, 0)
            } else if source.contains('/') {
                let (files, bytes) = download::hf_list_files(source)?;
                (Source::Hf { repo: source.into(), files }, (bytes / 1_000_000) as u32)
            } else {
                return Err(t!("Nguồn không hợp lệ: repo Hugging Face (user/repo), URL gói nén hoặc thư mục"));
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
                    .map_err(|e| t!("Thư mục {}: {}", path, e))?;
            }
            custom.translation.push(entry);
        }
        _ => return Err(t!("Loại model không hợp lệ")),
    }
    catalog::save_custom(&custom).map_err(|e| e.to_string())?;
    Ok(id)
}

pub fn setup(ui: &AppWindow, config: SharedConfig) {
    ui.set_gpu_api(if cfg!(target_os = "macos") { "Metal" } else { "Vulkan" }.into());
    apply_compute(&config);
    refresh(ui, &config);
    // Danh sách GPU cần khởi tạo Vulkan trong tiến trình Whisper (dưới một giây): đọc ở luồng nền, xong thì
    // áp lại card đã chọn và vẽ lại trang. macOS: Metal một GPU, không cần chọn.
    if !cfg!(target_os = "macos") && gpu::vulkan_loader() {
        let (w, c) = (ui.as_weak(), config.clone());
        std::thread::spawn(move || {
            let _ = WHISPER_GPUS.set(whisper::list_gpus());
            apply_compute(&c);
            let _ = w.upgrade_in_event_loop(move |ui| refresh(&ui, &c));
        });
    }
    setup_style(ui, &config);

    let (w, c) = (ui.as_weak(), config.clone());
    ui.on_model_download(move |id| {
        if let Some(ui) = w.upgrade() {
            start_download(&ui, &c, id.into());
        }
    });
    let (w, c) = (ui.as_weak(), config.clone());
    ui.on_model_delete(move |id| {
        let r = delete_files(&id);
        set_job(&id, r.err().map(|e| Job { progress: 0, error: t!("Lỗi: {}", e), busy: false }));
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
    ui.on_select_gpu(move |name| {
        {
            let mut cfg = c.lock().unwrap();
            cfg.gpu_name = (!name.is_empty()).then(|| name.to_string());
            // Chọn một card nghĩa là muốn chạy GPU.
            cfg.compute_device = Some("gpu".into());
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
            ui.set_add_message(t!("Đang kiểm tra...").into());
        }
        let (kind, name, source, langs) = (kind.to_string(), name.to_string(), source.to_string(), langs.to_string());
        let (w, c) = (w.clone(), c.clone());
        std::thread::spawn(move || {
            let r = add_model(&kind, &name, &source, &langs);
            let _ = slint::invoke_from_event_loop(move || {
                let Some(ui) = w.upgrade() else { return };
                match r {
                    Ok(_) => {
                        ui.set_add_open(false);
                        ui.set_add_name(SharedString::default());
                        ui.set_add_source(SharedString::default());
                        ui.set_add_langs(SharedString::default());
                        ui.set_add_error(false);
                        ui.set_add_message(SharedString::from(t!("Đã thêm «{}». Bấm Tải về nếu cần.", name)));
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

    ui.on_model_open(|id| {
        let p = model_path(&id).filter(|p| p.exists()).unwrap_or_else(catalog::models_dir);
        open_path(&p);
    });
    ui.on_open_models_dir(|| open_path(&catalog::models_dir()));
    let c = config.clone();
    ui.on_open_save_dir(move || open_path(&save_dir(&c)));
    let (w, c) = (ui.as_weak(), config.clone());
    ui.on_reset_save_dir(move || {
        {
            let mut cfg = c.lock().unwrap();
            cfg.caption_save_dir = None;
            let _ = cfg.save();
        }
        if let Some(ui) = w.upgrade() {
            refresh(&ui, &c);
        }
    });
    let (w, c) = (ui.as_weak(), config.clone());
    ui.on_pick_save_dir(move || {
        let start = save_dir(&c);
        let (w, c) = (w.clone(), c.clone());
        std::thread::spawn(move || {
            let r = pick_path(true, &t!("Chọn thư mục lưu phụ đề"), &start);
            let _ = slint::invoke_from_event_loop(move || {
                let Some(ui) = w.upgrade() else { return };
                match r {
                    Ok(Some(dir)) => {
                        let mut cfg = c.lock().unwrap();
                        cfg.caption_save_dir = Some(dir);
                        let _ = cfg.save();
                    }
                    Ok(None) => {}
                    Err(e) => {
                        ui.set_add_error(true);
                        ui.set_add_message(e.into());
                    }
                }
                refresh(&ui, &c);
            });
        });
    });
    let w = ui.as_weak();
    ui.on_pick_model_source(move |kind| {
        let whisper = kind.as_str() == "whisper";
        let w = w.clone();
        std::thread::spawn(move || {
            let title = if whisper { t!("Chọn file model Whisper (.bin)") } else { t!("Chọn thư mục model") };
            let r = pick_path(!whisper, &title, &home());
            let _ = slint::invoke_from_event_loop(move || {
                let Some(ui) = w.upgrade() else { return };
                match r {
                    Ok(Some(path)) => {
                        // Chưa có tên thì lấy theo tên thư mục / file.
                        if ui.get_add_name().trim().is_empty() {
                            let p = Path::new(&path);
                            let stem = p.file_stem().or_else(|| p.file_name()).map(|s| s.to_string_lossy().into_owned());
                            ui.set_add_name(stem.unwrap_or_default().into());
                        }
                        ui.set_add_source(path.into());
                        ui.set_add_message(SharedString::default());
                    }
                    Ok(None) => {}
                    Err(e) => {
                        ui.set_add_error(true);
                        ui.set_add_message(e.into());
                    }
                }
            });
        });
    });
}
