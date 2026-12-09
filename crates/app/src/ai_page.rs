//! Tab "AI API" trong Cài đặt: kết nối nhà cung cấp AI và chọn AI cho dịch / nhận dạng / tóm tắt.

use std::cell::RefCell;
use std::time::Duration;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use switch_sound_ai::{self as ai, Adapter, Endpoint, ProviderInfo};
use switch_sound_caption::ai_bridge;
use switch_sound_core::t;

use crate::ai_keys;
use crate::commands::SharedConfig;
use crate::{AiRow, AiUseRow, AppWindow, ModelOpt};

/// Logo nhúng sẵn (Simple Icons, CC0) theo tên file trong danh mục.
fn logo(file: &str) -> Option<slint::Image> {
    let data: &'static [u8] = match file {
        "openai.svg" => include_bytes!("../ui/icons/providers/openai.svg"),
        "anthropic.svg" => include_bytes!("../ui/icons/providers/anthropic.svg"),
        "gemini.svg" => include_bytes!("../ui/icons/providers/gemini.svg"),
        "openrouter.svg" => include_bytes!("../ui/icons/providers/openrouter.svg"),
        "deepseek.svg" => include_bytes!("../ui/icons/providers/deepseek.svg"),
        "mistral.svg" => include_bytes!("../ui/icons/providers/mistral.svg"),
        "xai.svg" => include_bytes!("../ui/icons/providers/xai.svg"),
        "azure.svg" => include_bytes!("../ui/icons/providers/azure.svg"),
        "ollama.svg" => include_bytes!("../ui/icons/providers/ollama.svg"),
        "lmstudio.svg" => include_bytes!("../ui/icons/providers/lmstudio.svg"),
        _ => return None,
    };
    slint::Image::load_from_svg_data(data).ok()
}

fn initial(name: &str) -> String {
    name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default()
}

/// Điểm kết nối cho nhà cung cấp `id` theo cấu hình + key đã lưu. `stt`: dùng model nhận dạng
/// (`realtime`: nhận dạng realtime qua WebSocket, model mặc định khác).
pub fn endpoint(cfg: &switch_sound_core::Config, id: &str, stt: bool, realtime: bool) -> Option<Endpoint> {
    let info = ai::by_id(id)?;
    let pc = cfg.ai.provider(id)?;
    // Nhận dạng qua chat (llama.cpp + model nghe được): dùng chính model chat của server.
    let stt_chat = stt && info.caps.stt_chat;
    let model = if stt {
        if !pc.stt_model.is_empty() {
            pc.stt_model.clone()
        } else if stt_chat {
            pc.model.clone()
        } else if realtime {
            ai::realtime::DEFAULT_MODEL.to_string()
        } else {
            "whisper-1".to_string()
        }
    } else if pc.model.is_empty() {
        info.default_model.to_string()
    } else {
        pc.model.clone()
    };
    let mut headers = Vec::new();
    if info.id == "openrouter" {
        // OpenRouter khuyến nghị nêu tên ứng dụng.
        headers.push(("HTTP-Referer".into(), "https://github.com/tandat2909/Switch-Sound-Live-Caption".into()));
        headers.push(("X-Title".into(), "Switch Sound".into()));
    }
    Some(Endpoint {
        adapter: info.adapter,
        base_url: if pc.base_url.is_empty() { info.base_url.to_string() } else { pc.base_url.clone() },
        api_key: ai_keys::get(id),
        model,
        extra_headers: headers,
        api_version: (!pc.api_version.is_empty()).then(|| pc.api_version.clone()),
        timeout_secs: 0,
        stt_chat,
    })
}

/// Truyền lựa chọn "dùng AI cho dịch / nhận dạng" sang crate phụ đề.
pub fn apply_routes(config: &SharedConfig) {
    let cfg = config.lock().unwrap().clone();
    // Realtime chỉ khi nhà cung cấp đang chọn hỗ trợ (cấu hình cũ / đổi nhà cung cấp -> theo câu).
    let realtime = cfg.ai.stt_realtime
        && cfg.ai.stt_with.as_deref().and_then(ai::by_id).is_some_and(|i| i.caps.stt_realtime);
    let route = |slot: &Option<String>, stt: bool| {
        let id = slot.as_deref()?;
        let info = ai::by_id(id)?;
        Some(ai_bridge::Route { name: info.name.to_string(), endpoint: endpoint(&cfg, id, stt, stt && realtime)? })
    };
    ai_bridge::set(ai_bridge::Routes {
        translate: route(&cfg.ai.translate_with, false),
        stt: route(&cfg.ai.stt_with, true),
        stt_realtime: realtime,
        stt_lang: cfg.ai.stt_lang.clone(),
    });
}

fn caps_text(info: &ProviderInfo) -> String {
    let mut v = vec!["Chat"];
    if info.caps.stream {
        v.push("Stream");
    }
    if info.caps.stt_file {
        v.push("STT");
    }
    if info.caps.stt_realtime {
        v.push("Realtime");
    }
    if info.caps.json {
        v.push("JSON");
    }
    if info.caps.oauth {
        v.push("OAuth");
    }
    v.join(" · ")
}

thread_local! {
    /// Nhà cung cấp đang mở trong hộp thoại.
    static EDITING: RefCell<String> = const { RefCell::new(String::new()) };
    /// Kết quả "Tìm AI trên máy": id -> base_url đã tìm thấy.
    static FOUND: RefCell<Vec<(String, String)>> = const { RefCell::new(Vec::new()) };
    /// Danh sách model đã tải theo nhà cung cấp (mở lại hộp thoại thì hiện ngay, rồi tải lại).
    static MODELS: RefCell<Vec<(String, Vec<String>)>> = const { RefCell::new(Vec::new()) };
    /// Tăng mỗi lần tải danh sách: kết quả cũ (đổi nhà cung cấp / gõ key tiếp) thì bỏ.
    static FETCH_GEN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Hẹn tải danh sách sau khi ngừng gõ key.
    static KEY_TIMER: slint::Timer = slint::Timer::default();
}

/// Key người dùng vừa nhập trong hộp thoại (rỗng: dùng key đã lưu).
fn typed_key(ui: &AppWindow) -> String {
    ui.get_ai_key().trim().to_string()
}

/// Phông chữ đơn cách theo hệ điều hành (key, mã model, địa chỉ).
pub(crate) fn mono_font() -> &'static str {
    if cfg!(windows) {
        "Consolas"
    } else if cfg!(target_os = "macos") {
        "Menlo"
    } else {
        "DejaVu Sans Mono"
    }
}

/// Gợi ý dạng key theo nhà cung cấp (ô nhập trống).
fn key_hint(id: &str) -> &'static str {
    match id {
        "openai" | "deepseek" => "sk-...",
        "anthropic" => "sk-ant-...",
        "gemini" => "AIza...",
        "openrouter" => "sk-or-...",
        "groq" => "gsk_...",
        "xai" => "xai-...",
        _ => "",
    }
}

/// Key đã lưu ở dạng che: giữ tiền tố công khai ("sk-ant-"), phần còn lại là dấu chấm.
fn mask_key(id: &str, key: &str) -> String {
    let hint = key_hint(id).trim_end_matches("...");
    let keep = if !hint.is_empty() && key.starts_with(hint) { hint.len() } else { key.chars().take(3).map(char::len_utf8).sum() };
    format!("{}{}", &key[..keep.min(key.len())], "•".repeat(16))
}

/// Dòng mô tả dưới tiêu đề hộp thoại, theo khả năng của nhà cung cấp.
fn describe(info: &ProviderInfo) -> String {
    let base = match (info.caps.chat, info.caps.stt_file) {
        (true, true) => t!("Dùng để dịch, tóm tắt và nhận dạng giọng nói trong ứng dụng."),
        (false, true) => t!("Dùng để nhận dạng giọng nói trong ứng dụng."),
        _ => t!("Dùng để dịch và tóm tắt nội dung trong ứng dụng."),
    };
    if info.caps.local {
        format!("{base} {}", t!("Chạy trên máy, không gửi dữ liệu ra ngoài."))
    } else {
        base
    }
}

/// Model nhận dạng giọng nói trong danh sách model (OpenAI, Groq…).
fn is_stt_model(m: &str) -> bool {
    let m = m.to_ascii_lowercase();
    m.contains("whisper") || m.contains("transcribe") || m.contains("-stt") || m.starts_with("stt")
}

/// Tên dễ đọc và mô tả của model quen thuộc ("claude-opus-5-5" -> "Opus 5.5").
pub(crate) fn model_info(id: &str) -> (String, String) {
    let desc = match id {
        "claude-haiku-5-5" => t!("Nhanh, chi phí thấp"),
        "claude-sonnet-5-5" => t!("Cân bằng tốc độ và chất lượng"),
        "claude-opus-5-5" => t!("Chất lượng cao nhất, chậm hơn"),
        _ => String::new(),
    };
    // claude-<dòng>-<major>[-<minor>][-ngày] -> "<Dòng> <major>.<minor>"
    let name = id
        .strip_prefix("claude-")
        .and_then(|rest| {
            let p: Vec<&str> = rest.split('-').collect();
            let digits = |x: &&&str| !x.is_empty() && x.chars().all(|c| c.is_ascii_digit());
            let (fam, major) = (p.first()?, p.get(1).filter(digits)?);
            let mut f = fam.chars();
            let fam = f.next().map(|c| c.to_uppercase().collect::<String>() + f.as_str())?;
            // Số phụ có 1–2 chữ số; dài hơn là ngày phát hành ("-20250929") nên bỏ qua.
            match p.get(2).filter(digits).filter(|m| m.len() <= 2) {
                Some(minor) => Some(format!("{fam} {major}.{minor}")),
                None => Some(format!("{fam} {major}")),
            }
        })
        .unwrap_or_default();
    (name, desc)
}

/// Model gợi ý sẵn khi chưa tải được danh sách (chưa nhập key).
fn curated(id: &str) -> Vec<String> {
    match id {
        "anthropic" => vec!["claude-haiku-5-5".into(), "claude-sonnet-5-5".into(), "claude-opus-5-5".into()],
        _ => ai::by_id(id).map(|i| i.default_model).filter(|m| !m.is_empty()).map(|m| vec![m.to_string()]).unwrap_or_default(),
    }
}

thread_local! {
    /// Danh sách đầy đủ trong hộp thoại: (model chat, model nhận dạng giọng nói).
    static OPTS: RefCell<(Vec<String>, Vec<String>)> = const { RefCell::new((Vec::new(), Vec::new())) };
    /// Danh sách đang hiện (đã lọc theo ô tìm), để đổi vị trí bấm -> mã model.
    static SHOWN: RefCell<(Vec<String>, Vec<String>)> = const { RefCell::new((Vec::new(), Vec::new())) };
}

/// Lọc và đưa danh sách `kind` ("chat" | "stt") lên hộp thoại.
fn show_opts(ui: &AppWindow, kind: &str, query: &str) {
    let id = editing();
    let rec = ai::by_id(&id).map(|i| i.default_model).unwrap_or_default();
    let q = query.trim().to_lowercase();
    let (all, current) = OPTS.with(|o| {
        let o = o.borrow();
        if kind == "stt" { (o.1.clone(), ui.get_ai_stt_model().to_string()) } else { (o.0.clone(), ui.get_ai_model().to_string()) }
    });
    let shown: Vec<String> = all
        .into_iter()
        .filter(|m| q.is_empty() || m.to_lowercase().contains(&q) || model_info(m).0.to_lowercase().contains(&q))
        .collect();
    let rows: Vec<ModelOpt> = shown
        .iter()
        .map(|m| {
            let (name, desc) = model_info(m);
            ModelOpt {
                id: m.as_str().into(),
                name: name.into(),
                desc: desc.into(),
                recommended: kind == "chat" && m == rec,
                selected: *m == current,
            }
        })
        .collect();
    let model = ModelRc::new(VecModel::from(rows));
    SHOWN.with(|s| {
        let mut s = s.borrow_mut();
        if kind == "stt" {
            s.1 = shown;
        } else {
            s.0 = shown;
        }
    });
    if kind == "stt" {
        ui.set_ai_stt_opts(model);
    } else {
        ui.set_ai_model_opts(model);
    }
}

fn set_model(ui: &AppWindow, kind: &str, model: &str) {
    let name = SharedString::from(model_info(model).0);
    if kind == "stt" {
        ui.set_ai_stt_model(model.into());
        ui.set_ai_stt_model_name(name);
    } else {
        ui.set_ai_model(model.into());
        ui.set_ai_model_name(name);
    }
}

/// Đưa danh sách model (đã tải hoặc gợi ý sẵn) vào hộp thoại.
fn show_models(ui: &AppWindow, models: &[String]) {
    let id = editing();
    // Model gợi ý lên đầu (theo thứ tự gợi ý), còn lại theo bảng chữ cái.
    let cur = curated(&id);
    let mut chat: Vec<String> = cur.iter().filter(|c| models.is_empty() || models.contains(c)).cloned().collect();
    let mut rest: Vec<String> = models.iter().filter(|m| !cur.contains(m) && !is_stt_model(m)).cloned().collect();
    rest.sort();
    chat.extend(rest);
    let stt: Vec<String> = models.iter().filter(|m| is_stt_model(m)).cloned().collect();
    OPTS.with(|o| *o.borrow_mut() = (chat, stt));
    show_opts(ui, "chat", "");
    show_opts(ui, "stt", "");
}

/// Tải danh sách model của nhà cung cấp đang mở trong hộp thoại (luồng nền).
/// `quiet`: tự tải (mở hộp thoại / vừa dán key), chỉ báo khi lỗi.
fn fetch_models(ui: &AppWindow, quiet: bool) {
    let id = editing();
    let Some(info) = ai::by_id(&id) else { return };
    let Some(ep) = endpoint_from_dialog(ui, &id) else { return };
    if !info.caps.models_list || (info.needs_key && ep.api_key.is_none()) {
        return;
    }
    let gen = FETCH_GEN.with(|g| {
        g.set(g.get() + 1);
        g.get()
    });
    ui.set_ai_loading_models(true);
    let w = ui.as_weak();
    std::thread::spawn(move || {
        let r = ai::list_models(&ep);
        let _ = slint::invoke_from_event_loop(move || {
            if FETCH_GEN.with(|g| g.get()) != gen || editing() != id {
                return;
            }
            let Some(ui) = w.upgrade() else { return };
            ui.set_ai_loading_models(false);
            ui.set_ai_busy(false);
            match r {
                Ok(mut models) => {
                    models.sort();
                    models.dedup();
                    show_models(&ui, &models);
                    MODELS.with(|c| {
                        let mut c = c.borrow_mut();
                        c.retain(|(i, _)| *i != id);
                        c.push((id.clone(), models.clone()));
                    });
                    if !quiet || ui.get_ai_error() {
                        ui.set_ai_error(false);
                        ui.set_ai_message(if models.is_empty() {
                            t!("Kết nối được.").into()
                        } else {
                            t!("Kết nối được · {} model. Chọn model rồi bấm Lưu.", models.len()).into()
                        });
                    }
                }
                Err(e) => {
                    ui.set_ai_error(true);
                    ui.set_ai_message(e.to_string().into());
                }
            }
        });
    });
}

/// Các lựa chọn cho một mục "dùng AI cho": (mã nhà cung cấp hoặc None, tên hiển thị).
fn use_options(cfg: &switch_sound_core::Config, need: impl Fn(&ProviderInfo) -> bool, none_label: String) -> Vec<(Option<String>, String)> {
    let mut v = vec![(None, none_label)];
    for info in ai::catalog() {
        let ok = cfg.ai.provider(info.id).is_some_and(|p| p.connected) && need(&info);
        if ok {
            let model = cfg.ai.provider(info.id).map(|p| p.model.clone()).unwrap_or_default();
            let label = if model.is_empty() { info.name.to_string() } else { format!("{} · {model}", info.name) };
            v.push((Some(info.id.to_string()), label));
        }
    }
    v
}

/// Các lựa chọn nhận dạng giọng nói: (nhà cung cấp, realtime, tên hiển thị). Nhà cung cấp hỗ trợ
/// realtime có thêm mục "realtime (WebSocket)" ngay sau mục theo câu.
fn stt_options(cfg: &switch_sound_core::Config, none_label: String) -> Vec<(Option<String>, bool, String)> {
    let mut v = Vec::new();
    for (id, label) in use_options(cfg, |i| i.caps.stt_file, none_label) {
        let rt = id.as_deref().and_then(ai::by_id).filter(|i| i.caps.stt_realtime);
        v.push((id.clone(), false, label));
        if let Some(info) = rt {
            v.push((id, true, t!("{} · realtime (WebSocket)", info.name)));
        }
    }
    v
}

/// Ngôn ngữ nói cho nhận dạng qua AI: (mã hoặc None = tự nhận diện, tên hiển thị).
fn stt_lang_options() -> Vec<(Option<String>, String)> {
    let mut v = vec![(None, t!("Tự nhận diện"))];
    for (code, name) in [
        ("vi", t!("Tiếng Việt")),
        ("en", t!("Tiếng Anh")),
        ("zh", t!("Tiếng Trung")),
        ("ja", t!("Tiếng Nhật")),
        ("ko", t!("Tiếng Hàn")),
        ("fr", t!("Tiếng Pháp")),
        ("de", t!("Tiếng Đức")),
        ("es", t!("Tiếng Tây Ban Nha")),
        ("ru", t!("Tiếng Nga")),
        ("th", t!("Tiếng Thái")),
        ("id", t!("Tiếng Indonesia")),
    ] {
        v.push((Some(code.to_string()), name));
    }
    v
}

fn set_select(
    opts: &[(Option<String>, String)],
    current: &Option<String>,
    set_opts: impl Fn(ModelRc<SharedString>),
    set_index: impl Fn(i32),
) {
    set_opts(ModelRc::new(VecModel::from(opts.iter().map(|(_, l)| SharedString::from(l.as_str())).collect::<Vec<_>>())));
    set_index(opts.iter().position(|(id, _)| id == current).unwrap_or(0) as i32);
}

pub fn refresh(ui: &AppWindow, config: &SharedConfig) {
    let cfg = config.lock().unwrap().clone();
    let rows: Vec<AiRow> = ai::catalog()
        .into_iter()
        .map(|info| {
            let pc = cfg.ai.provider(info.id);
            let connected = pc.is_some_and(|p| p.connected);
            let img = logo(info.logo);
            let found = FOUND.with(|f| f.borrow().iter().any(|(id, _)| id == info.id));
            let status = if found && !connected {
                t!("Đang chạy trên máy — bấm Kết nối")
            } else if !connected && info.caps.local {
                t!("Chưa thấy chạy trên máy")
            } else if !connected {
                t!("Chưa kết nối")
            } else {
                String::new()
            };
            AiRow {
                id: info.id.into(),
                name: info.name.into(),
                has_logo: img.is_some(),
                logo: img.unwrap_or_default(),
                initial: initial(info.name).into(),
                connected,
                local: info.caps.local,
                caps: caps_text(&info).into(),
                model: pc.map(|p| p.model.clone()).unwrap_or_default().into(),
                status: status.into(),
            }
        })
        .collect();
    let n = rows.iter().filter(|r| r.connected).count();
    ui.set_ai_connected_count(if n > 0 { n.to_string().into() } else { SharedString::default() });
    ui.set_ai_providers(ModelRc::new(VecModel::from(rows)));

    let tr = use_options(&cfg, |i| i.caps.chat, t!("Trên máy (Opus-MT / M2M100)"));
    set_select(&tr, &cfg.ai.translate_with, |m| ui.set_ai_translate_options(m), |i| ui.set_ai_translate_index(i));
    let stt = stt_options(&cfg, t!("Không dùng"));
    let labels: Vec<SharedString> = stt.iter().map(|(_, _, l)| SharedString::from(l.as_str())).collect();
    ui.set_ai_stt_options(ModelRc::new(VecModel::from(labels)));
    let idx = stt
        .iter()
        .position(|(id, rt, _)| *id == cfg.ai.stt_with && *rt == cfg.ai.stt_realtime)
        .or_else(|| stt.iter().position(|(id, _, _)| *id == cfg.ai.stt_with))
        .unwrap_or(0);
    ui.set_ai_stt_index(idx as i32);
    set_select(&stt_lang_options(), &cfg.ai.stt_lang, |m| ui.set_ai_stt_lang_options(m), |i| ui.set_ai_stt_lang_index(i));
    let sum = use_options(&cfg, |i| i.caps.chat, t!("Không dùng"));
    set_select(&sum, &cfg.ai.summary_with, |m| ui.set_ai_summary_options(m), |i| ui.set_ai_summary_index(i));

    // Nhà cung cấp đã kết nối, hiện trong tab Nhận dạng / Dịch phụ đề.
    let use_row = |info: &ProviderInfo, model: String, mode: String, realtime: bool, active: bool| {
        let img = logo(info.logo);
        AiUseRow {
            id: info.id.into(),
            name: info.name.into(),
            has_logo: img.is_some(),
            logo: img.unwrap_or_default(),
            initial: initial(info.name).into(),
            model: model.into(),
            mode: mode.into(),
            realtime,
            active,
        }
    };
    let mut stt_rows = Vec::new();
    let mut tr_rows = Vec::new();
    for info in ai::catalog() {
        let Some(pc) = cfg.ai.provider(info.id).filter(|p| p.connected) else { continue };
        let mine = |slot: &Option<String>| slot.as_deref() == Some(info.id);
        if info.caps.stt_file {
            let active = mine(&cfg.ai.stt_with) && !cfg.ai.stt_realtime;
            stt_rows.push(use_row(&info, pc.stt_model.clone(), t!("Theo câu"), false, active));
        }
        if info.caps.stt_realtime {
            let active = mine(&cfg.ai.stt_with) && cfg.ai.stt_realtime;
            stt_rows.push(use_row(&info, pc.stt_model.clone(), t!("Realtime"), true, active));
        }
        if info.caps.chat {
            let mode = if info.caps.stream { t!("LLM · Stream") } else { "LLM".to_string() };
            tr_rows.push(use_row(&info, pc.model.clone(), mode, false, mine(&cfg.ai.translate_with)));
        }
    }
    ui.set_ai_stt_rows(ModelRc::new(VecModel::from(stt_rows)));
    ui.set_ai_translate_rows(ModelRc::new(VecModel::from(tr_rows)));
}

fn open_dialog(ui: &AppWindow, config: &SharedConfig, id: &str) {
    let Some(info) = ai::by_id(id) else { return };
    let cfg = config.lock().unwrap().clone();
    let pc = cfg.ai.provider(id).cloned().unwrap_or_default();
    EDITING.with(|e| *e.borrow_mut() = id.to_string());
    let found_url = FOUND.with(|f| f.borrow().iter().find(|(i, _)| i == id).map(|(_, u)| u.clone()));
    let img = logo(info.logo);
    ui.set_ai_name(info.name.into());
    ui.set_ai_has_logo(img.is_some());
    ui.set_ai_logo(img.unwrap_or_default());
    ui.set_ai_initial(initial(info.name).into());
    ui.set_ai_local(info.caps.local);
    ui.set_ai_needs_key(info.needs_key);
    ui.set_ai_has_key(ai_keys::get(id).is_some());
    ui.set_ai_key_page(info.key_url.is_some());
    ui.set_ai_oauth(info.caps.oauth);
    ui.set_ai_stt(info.caps.stt_file);
    ui.set_ai_azure(info.adapter == Adapter::Azure);
    ui.set_ai_is_connected(pc.connected);
    ui.set_ai_busy(false);
    let base = if !pc.base_url.is_empty() { pc.base_url.clone() } else { found_url.unwrap_or_else(|| info.base_url.to_string()) };
    ui.set_ai_base(base.into());
    let saved_key = ai_keys::get(id);
    ui.set_ai_key(SharedString::default());
    ui.set_ai_key_editing(false);
    ui.set_ai_key_visible(false);
    ui.set_ai_key_hint(key_hint(id).into());
    ui.set_ai_key_masked(saved_key.as_deref().map(|k| mask_key(id, k)).unwrap_or_default().into());
    ui.set_ai_desc(describe(&info).into());
    let model = if pc.model.is_empty() { info.default_model.to_string() } else { pc.model.clone() };
    set_model(ui, "chat", &model);
    set_model(ui, "stt", &pc.stt_model);
    ui.set_ai_version(pc.api_version.as_str().into());
    // Giá trị đang lưu: nút Lưu chỉ sáng khi có thay đổi.
    ui.set_ai_orig_model(model.as_str().into());
    ui.set_ai_orig_stt(pc.stt_model.as_str().into());
    ui.set_ai_orig_base(ui.get_ai_base());
    ui.set_ai_orig_version(pc.api_version.as_str().into());
    ui.set_ai_loading_models(false);
    ui.set_ai_message(SharedString::default());
    ui.set_ai_error(false);
    // Danh sách đã tải lần trước hiện ngay; có key (hoặc không cần key) thì tải lại.
    let cached = MODELS.with(|c| c.borrow().iter().find(|(i, _)| i == id).map(|(_, m)| m.clone())).unwrap_or_default();
    show_models(ui, &cached);
    ui.set_mono_font(mono_font().into());
    KEY_TIMER.with(|t| t.stop());
    FETCH_GEN.with(|g| g.set(g.get() + 1));
    ui.set_ai_open(true);
    fetch_models(ui, true);
}

/// Điểm kết nối từ các ô đang nhập trong hộp thoại (key trống = dùng key đã lưu).
fn endpoint_from_dialog(ui: &AppWindow, id: &str) -> Option<Endpoint> {
    let info = ai::by_id(id)?;
    let key = typed_key(ui);
    Some(Endpoint {
        adapter: info.adapter,
        base_url: ui.get_ai_base().trim().to_string(),
        api_key: if key.is_empty() { ai_keys::get(id) } else { Some(key) },
        model: ui.get_ai_model().trim().to_string(),
        api_version: Some(ui.get_ai_version().trim().to_string()).filter(|v| !v.is_empty()),
        timeout_secs: 20,
        ..Default::default()
    })
}

fn editing() -> String {
    EDITING.with(|e| e.borrow().clone())
}

pub fn setup(ui: &AppWindow, config: SharedConfig) {
    apply_routes(&config);
    refresh(ui, &config);

    let (w, c) = (ui.as_weak(), config.clone());
    ui.on_ai_configure(move |id| {
        if let Some(ui) = w.upgrade() {
            open_dialog(&ui, &c, &id);
        }
    });

    let w = ui.as_weak();
    ui.on_ai_get_key(move || {
        if let Some(url) = ai::by_id(&editing()).and_then(|i| i.key_url) {
            let _ = opener::open_browser(url);
        }
        if let Some(ui) = w.upgrade() {
            ui.set_ai_error(false);
            ui.set_ai_message(t!("Tạo key trên trang vừa mở rồi dán vào ô API key.").into());
        }
    });

    // Kiểm tra: tải danh sách model (hoặc gửi một câu ngắn nếu nhà cung cấp không liệt kê model).
    let w = ui.as_weak();
    ui.on_ai_test(move || {
        let Some(ui) = w.upgrade() else { return };
        let id = editing();
        let Some(ep) = endpoint_from_dialog(&ui, &id) else { return };
        let lists = ai::by_id(&id).is_some_and(|i| i.caps.models_list);
        ui.set_ai_busy(true);
        ui.set_ai_error(false);
        ui.set_ai_message(t!("Đang kiểm tra…").into());
        if lists {
            if ep.api_key.is_none() && ai::by_id(&id).is_some_and(|i| i.needs_key) {
                ui.set_ai_busy(false);
                ui.set_ai_error(true);
                ui.set_ai_message(t!("Chưa nhập API key").into());
                return;
            }
            fetch_models(&ui, false);
            return;
        }
        let w = w.clone();
        std::thread::spawn(move || {
            let req = ai::ChatRequest { messages: vec![ai::Message::user("Reply with: OK")], max_tokens: Some(5), ..Default::default() };
            let r = ai::chat(&ep, &req, None);
            let _ = slint::invoke_from_event_loop(move || {
                let Some(ui) = w.upgrade() else { return };
                ui.set_ai_busy(false);
                match r {
                    Ok(_) => {
                        ui.set_ai_error(false);
                        ui.set_ai_message(t!("Kết nối được.").into());
                    }
                    Err(e) => {
                        ui.set_ai_error(true);
                        ui.set_ai_message(e.to_string().into());
                    }
                }
            });
        });
    });

    // Ô chọn model: tìm, chọn, gõ mã khác rồi Enter.
    let w = ui.as_weak();
    ui.on_ai_model_search(move |kind, q| {
        if let Some(ui) = w.upgrade() {
            show_opts(&ui, &kind, &q);
        }
    });
    let w = ui.as_weak();
    ui.on_ai_model_pick(move |kind, i| {
        let Some(ui) = w.upgrade() else { return };
        let m = SHOWN.with(|s| {
            let s = s.borrow();
            let list = if kind.as_str() == "stt" { &s.1 } else { &s.0 };
            list.get(i.max(0) as usize).cloned()
        });
        if let Some(m) = m {
            set_model(&ui, &kind, &m);
            show_opts(&ui, &kind, "");
        }
    });
    let w = ui.as_weak();
    ui.on_ai_model_custom(move |kind, text| {
        let Some(ui) = w.upgrade() else { return };
        set_model(&ui, &kind, text.trim());
        show_opts(&ui, &kind, "");
    });

    // Gõ / dán API key: ngừng gõ 0,8 s thì tự tải danh sách model.
    let w = ui.as_weak();
    ui.on_ai_key_edited(move || {
        let Some(ui) = w.upgrade() else { return };
        if typed_key(&ui).len() < 8 {
            return;
        }
        let w = w.clone();
        KEY_TIMER.with(|t| {
            t.start(slint::TimerMode::SingleShot, Duration::from_millis(800), move || {
                if let Some(ui) = w.upgrade() {
                    if ui.get_ai_open() {
                        fetch_models(&ui, true);
                    }
                }
            })
        });
    });

    let (w, c) = (ui.as_weak(), config.clone());
    ui.on_ai_save(move || {
        let Some(ui) = w.upgrade() else { return };
        let id = editing();
        let Some(info) = ai::by_id(&id) else { return };
        let key = typed_key(&ui);
        if !key.is_empty() {
            match ai_keys::set(&id, &key) {
                Ok(ai_keys::Store::File) => {
                    ui.set_ai_message(t!("Đã lưu (máy không có keychain: key lưu trong file cấu hình riêng, chỉ bạn đọc được).").into());
                }
                Ok(ai_keys::Store::Keychain) => ui.set_ai_message(t!("Đã lưu.").into()),
                Err(e) => {
                    ui.set_ai_error(true);
                    ui.set_ai_message(t!("Không lưu được API key: {}", e).into());
                    return;
                }
            }
        } else {
            ui.set_ai_message(t!("Đã lưu.").into());
        }
        if info.needs_key && ai_keys::get(&id).is_none() {
            ui.set_ai_error(true);
            ui.set_ai_message(t!("Chưa nhập API key").into());
            return;
        }
        {
            let mut cfg = c.lock().unwrap();
            let p = cfg.ai.provider_mut(&id);
            let base = ui.get_ai_base().trim().to_string();
            p.base_url = if base == info.base_url { String::new() } else { base };
            p.model = ui.get_ai_model().trim().to_string();
            p.stt_model = ui.get_ai_stt_model().trim().to_string();
            p.api_version = ui.get_ai_version().trim().to_string();
            p.connected = true;
            let _ = cfg.save();
        }
        ui.set_ai_error(false);
        ui.set_ai_is_connected(true);
        let saved_key = ai_keys::get(&id);
        ui.set_ai_has_key(saved_key.is_some());
        ui.set_ai_key_masked(saved_key.as_deref().map(|k| mask_key(&id, k)).unwrap_or_default().into());
        ui.set_ai_key(SharedString::default());
        ui.set_ai_key_editing(false);
        ui.set_ai_orig_model(ui.get_ai_model());
        ui.set_ai_orig_stt(ui.get_ai_stt_model());
        ui.set_ai_orig_base(ui.get_ai_base());
        ui.set_ai_orig_version(ui.get_ai_version());
        apply_routes(&c);
        refresh(&ui, &c);
    });

    let (w, c) = (ui.as_weak(), config.clone());
    ui.on_ai_disconnect(move || {
        let Some(ui) = w.upgrade() else { return };
        let id = editing();
        ai_keys::delete(&id);
        {
            let mut cfg = c.lock().unwrap();
            cfg.ai.remove(&id);
            let _ = cfg.save();
        }
        apply_routes(&c);
        refresh(&ui, &c);
        ui.set_ai_open(false);
    });

    // Đăng nhập một chạm (OpenRouter PKCE).
    let (w, c) = (ui.as_weak(), config.clone());
    ui.on_ai_oauth_login(move || {
        let Some(ui) = w.upgrade() else { return };
        let id = editing();
        let login = match ai::oauth::start() {
            Ok(l) => l,
            Err(e) => {
                ui.set_ai_error(true);
                ui.set_ai_message(e.to_string().into());
                return;
            }
        };
        let _ = opener::open_browser(&login.url);
        ui.set_ai_error(false);
        ui.set_ai_message(t!("Đang chờ bạn đồng ý trên trình duyệt…").into());
        let (w, c) = (w.clone(), c.clone());
        std::thread::spawn(move || {
            let r = login.finish(Duration::from_secs(300));
            let _ = slint::invoke_from_event_loop(move || {
                let Some(ui) = w.upgrade() else { return };
                match r.map_err(|e| e.to_string()).and_then(|key| ai_keys::set(&id, &key).map(|_| ())) {
                    Ok(()) => {
                        {
                            let mut cfg = c.lock().unwrap();
                            let p = cfg.ai.provider_mut(&id);
                            if p.model.is_empty() {
                                p.model = ui.get_ai_model().trim().to_string();
                            }
                            p.connected = true;
                            let _ = cfg.save();
                        }
                        ui.set_ai_error(false);
                        ui.set_ai_has_key(true);
                        ui.set_ai_is_connected(true);
                        ui.set_ai_message(t!("Đã kết nối. Bấm Kiểm tra để chọn model.").into());
                        apply_routes(&c);
                        refresh(&ui, &c);
                    }
                    Err(e) => {
                        ui.set_ai_error(true);
                        ui.set_ai_message(e.into());
                    }
                }
            });
        });
    });

    // Tìm server AI chạy trên máy.
    let (w, c) = (ui.as_weak(), config.clone());
    ui.on_ai_detect(move || {
        let Some(ui) = w.upgrade() else { return };
        ui.set_ai_detect_message(t!("Đang tìm Ollama, LM Studio, llama.cpp trên máy…").into());
        let (w, c) = (w.clone(), c.clone());
        std::thread::spawn(move || {
            let found = ai::detect::local_servers();
            let _ = slint::invoke_from_event_loop(move || {
                let Some(ui) = w.upgrade() else { return };
                let msg = if found.is_empty() {
                    t!("Không thấy server AI nào chạy trên máy. Cài Ollama hoặc LM Studio rồi thử lại.")
                } else {
                    let names: Vec<String> = found
                        .iter()
                        .map(|f| {
                            let name = ai::by_id(f.provider_id).map(|i| i.name).unwrap_or(f.provider_id);
                            t!("{} ({} model)", name, f.models.len())
                        })
                        .collect();
                    t!("Tìm thấy: {}", names.join(", "))
                };
                FOUND.with(|f| *f.borrow_mut() = found.iter().map(|x| (x.provider_id.to_string(), x.base_url.clone())).collect());
                ui.set_ai_detect_message(msg.into());
                refresh(&ui, &c);
            });
        });
    });

    // Nút "Dùng" trong tab Nhận dạng / Phụ đề: bấm lại thì thôi dùng.
    let (w, c) = (ui.as_weak(), config.clone());
    ui.on_ai_use(move |kind, id, realtime| {
        let Some(ui) = w.upgrade() else { return };
        {
            let mut cfg = c.lock().unwrap();
            let id = id.to_string();
            if kind.as_str() == "stt" {
                let on = cfg.ai.stt_with.as_deref() == Some(id.as_str()) && cfg.ai.stt_realtime == realtime;
                cfg.ai.stt_with = if on { None } else { Some(id) };
                cfg.ai.stt_realtime = !on && realtime;
            } else {
                let on = cfg.ai.translate_with.as_deref() == Some(id.as_str());
                cfg.ai.translate_with = if on { None } else { Some(id) };
            }
            let _ = cfg.save();
        }
        apply_routes(&c);
        refresh(&ui, &c);
    });

    let (w, c) = (ui.as_weak(), config.clone());
    ui.on_ai_set_use(move |kind, index| {
        let Some(ui) = w.upgrade() else { return };
        {
            let mut cfg = c.lock().unwrap();
            let snapshot = cfg.clone();
            let pick = index.max(0) as usize;
            if kind.as_str() == "stt" {
                let (id, rt) = stt_options(&snapshot, String::new())
                    .get(pick)
                    .map(|(id, rt, _)| (id.clone(), *rt))
                    .unwrap_or((None, false));
                cfg.ai.stt_with = id;
                cfg.ai.stt_realtime = rt;
            } else if kind.as_str() == "stt-lang" {
                cfg.ai.stt_lang = stt_lang_options().get(pick).and_then(|(code, _)| code.clone());
            } else {
                let (opts, slot) = match kind.as_str() {
                    "translate" => (use_options(&snapshot, |i| i.caps.chat, String::new()), &mut cfg.ai.translate_with),
                    _ => (use_options(&snapshot, |i| i.caps.chat, String::new()), &mut cfg.ai.summary_with),
                };
                *slot = opts.get(pick).and_then(|(id, _)| id.clone());
            }
            let _ = cfg.save();
        }
        apply_routes(&c);
        refresh(&ui, &c);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_names() {
        assert_eq!(model_info("claude-opus-5-5").0, "Opus 5.5");
        assert_eq!(model_info("claude-fable-5").0, "Fable 5");
        assert_eq!(model_info("claude-sonnet-4-20250514").0, "Sonnet 4");
        assert_eq!(model_info("claude-haiku-4-5-20251001").0, "Haiku 4.5");
        assert_eq!(model_info("gpt-4o-mini").0, "");
    }

    #[test]
    fn masked_key_keeps_public_prefix_only() {
        assert_eq!(mask_key("anthropic", "sk-ant-api03-secret"), format!("sk-ant-{}", "•".repeat(16)));
        assert!(!mask_key("openai", "sk-proj-secret").contains("secret"));
        assert!(is_stt_model("whisper-1") && is_stt_model("gpt-4o-mini-transcribe") && !is_stt_model("gpt-4o-mini-tts"));
    }
}
