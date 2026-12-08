//! Tab "AI API" trong Cài đặt: kết nối nhà cung cấp AI và chọn AI cho dịch / nhận dạng / tóm tắt.

use std::cell::RefCell;
use std::time::Duration;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use switch_sound_ai::{self as ai, Adapter, Endpoint, ProviderInfo};
use switch_sound_caption::ai_bridge;
use switch_sound_core::t;

use crate::ai_keys;
use crate::commands::SharedConfig;
use crate::{AiRow, AppWindow};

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
    let model = if stt {
        if !pc.stt_model.is_empty() {
            pc.stt_model.clone()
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
    let sum = use_options(&cfg, |i| i.caps.chat, t!("Không dùng"));
    set_select(&sum, &cfg.ai.summary_with, |m| ui.set_ai_summary_options(m), |i| ui.set_ai_summary_index(i));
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
    ui.set_ai_key(SharedString::default());
    ui.set_ai_model(if pc.model.is_empty() { info.default_model.into() } else { pc.model.as_str().into() });
    ui.set_ai_stt_model(pc.stt_model.as_str().into());
    ui.set_ai_version(pc.api_version.as_str().into());
    ui.set_ai_models(ModelRc::new(VecModel::<SharedString>::default()));
    ui.set_ai_message(SharedString::default());
    ui.set_ai_error(false);
    ui.set_ai_open(true);
}

/// Điểm kết nối từ các ô đang nhập trong hộp thoại (key trống = dùng key đã lưu).
fn endpoint_from_dialog(ui: &AppWindow, id: &str) -> Option<Endpoint> {
    let info = ai::by_id(id)?;
    let key = ui.get_ai_key().trim().to_string();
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
        let w = w.clone();
        std::thread::spawn(move || {
            let r: Result<Vec<String>, ai::AiError> = if lists {
                ai::list_models(&ep)
            } else {
                let req = ai::ChatRequest { messages: vec![ai::Message::user("Reply with: OK")], max_tokens: Some(5), ..Default::default() };
                ai::chat(&ep, &req, None).map(|_| Vec::new())
            };
            let _ = slint::invoke_from_event_loop(move || {
                let Some(ui) = w.upgrade() else { return };
                ui.set_ai_busy(false);
                match r {
                    Ok(models) => {
                        ui.set_ai_error(false);
                        ui.set_ai_message(if models.is_empty() {
                            t!("Kết nối được.").into()
                        } else {
                            t!("Kết nối được · {} model. Chọn model rồi bấm Lưu.", models.len()).into()
                        });
                        let list: Vec<SharedString> = models.into_iter().map(SharedString::from).collect();
                        ui.set_ai_models(ModelRc::new(VecModel::from(list)));
                    }
                    Err(e) => {
                        ui.set_ai_error(true);
                        ui.set_ai_message(e.to_string().into());
                    }
                }
            });
        });
    });

    let (w, c) = (ui.as_weak(), config.clone());
    ui.on_ai_save(move || {
        let Some(ui) = w.upgrade() else { return };
        let id = editing();
        let Some(info) = ai::by_id(&id) else { return };
        let key = ui.get_ai_key().trim().to_string();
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
        ui.set_ai_has_key(ai_keys::get(&id).is_some());
        ui.set_ai_key(SharedString::default());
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
