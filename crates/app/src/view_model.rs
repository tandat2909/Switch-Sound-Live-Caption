//! Chuyển dữ liệu lõi (thiết bị, luồng, quy tắc) thành model của Slint.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use slint::{Color, ComponentHandle, Model, ModelRc, SharedString, VecModel};
use switch_sound_core::{app_key, routing, Config, Device, DeviceKind, PortKind, Stream};

use crate::captions;
use crate::{AppData, AppGroup, AppWindow, ChipData, DeviceData, RuleData};

/// Trạng thái gửi từ luồng nền lên UI (chỉ dữ liệu thuần, Send được).
pub struct Snapshot {
    pub devices: Vec<Device>,
    pub streams: Vec<Stream>,
    pub config: Config,
    /// Tên thiết bị không chỉnh được âm lượng (thanh âm lượng bị làm mờ).
    pub fixed_volume: Vec<String>,
}

thread_local! {
    /// Nhóm đang mở rộng (theo khoá ứng dụng).
    static EXPANDED: RefCell<HashSet<String>> = Default::default();
}

/// Khả năng của backend âm thanh -> global PlatformCaps (cửa sổ chính và popup khay).
pub fn apply_caps(ui: &AppWindow, caps: switch_sound_core::Caps) {
    let g = ui.global::<crate::PlatformCaps>();
    g.set_multi_device(caps.multi_device);
    g.set_stream_capture(caps.per_stream_capture);
    g.set_set_default(caps.set_default);
    g.set_stream_volume(caps.stream_volume);
    crate::tray_popup::apply_caps(caps);
}

/// Tạo các model rỗng ban đầu cho cửa sổ chính.
pub fn init(ui: &AppWindow) {
    ui.set_devices(ModelRc::new(VecModel::<DeviceData>::default()));
    ui.set_apps(ModelRc::new(VecModel::<AppData>::default()));
    ui.set_rules(ModelRc::new(VecModel::<RuleData>::default()));
    ui.set_groups(ModelRc::new(VecModel::<AppGroup>::default()));
}

pub fn apply_snapshot(ui: &AppWindow, snap: Snapshot) {
    let Snapshot { devices, streams, config, fixed_volume } = snap;
    let real: Vec<&Device> = devices.iter().filter(|d| !d.is_combo()).collect();

    // Mỗi luồng một hàng; các luồng cùng ứng dụng đứng cạnh nhau.
    let mut order: Vec<String> = Vec::new();
    for s in &streams {
        let k = app_key(s);
        if !order.contains(&k) {
            order.push(k);
        }
    }
    let mut rows: Vec<(&String, usize, usize, &Stream)> = Vec::new(); // (key, thứ tự, tổng, luồng)
    for k in &order {
        let group: Vec<&Stream> = streams.iter().filter(|s| &app_key(s) == k).collect();
        let n = group.len();
        for (i, s) in group.into_iter().enumerate() {
            rows.push((k, i + 1, n, s));
        }
    }

    let mut usage: HashMap<String, i32> = HashMap::new();
    let apps: Vec<AppData> = rows
        .iter()
        .map(|(key, nth, total, st)| {
            let targets = routing::current_targets(st, &devices);
            for t in &targets {
                *usage.entry(t.clone()).or_default() += 1;
            }
            app_row(key, *nth, *total, st, &targets, &real, &config)
        })
        .collect();

    let devs: Vec<DeviceData> = real
        .iter()
        .map(|d| DeviceData {
            name: d.name.as_str().into(),
            label: d.description.as_str().into(),
            short: d.short_label().into(),
            kind: d.kind_key().into(),
            kind_label: d.output_label().into(),
            detail: device_detail(d).into(),
            is_default: d.is_default,
            volume: d.volume_percent as i32,
            muted: d.muted,
            count: usage.get(&d.name).copied().unwrap_or(0),
            volume_fixed: fixed_volume.contains(&d.name),
        })
        .collect();

    let rules: Vec<RuleData> = config
        .rules
        .iter()
        .map(|r| {
            let labels: Vec<String> = r
                .targets
                .iter()
                .map(|t| match real.iter().find(|d| &d.name == t) {
                    Some(d) => d.short_label(),
                    None => switch_sound_core::t!("{} (chưa kết nối)", t),
                })
                .collect();
            RuleData {
                app: r.app.as_str().into(),
                targets: labels.join(" + ").into(),
                online: r.targets.iter().all(|t| real.iter().any(|d| &d.name == t)),
            }
        })
        .collect();

    // Chỉ nhớ trạng thái mở rộng của các ứng dụng còn đang phát.
    EXPANDED.with(|e| e.borrow_mut().retain(|k| order.contains(k)));
    let groups = build_groups(&order, &streams, &apps, &devices, &real, &config);
    sync_groups(&ui.get_groups(), groups);
    sync(&ui.get_apps(), apps, |a| a.stream.to_string().into());
    // Phòng phụ đề nhận / mất luồng trước, rồi mới tự mở phụ đề (luồng đã vào phòng thì không mở phòng mới).
    captions::sync_rooms(&streams, &ui.get_apps());
    captions::auto_open(ui);
    sync(&ui.get_devices(), devs, |d| d.name.clone());
    sync(&ui.get_rules(), rules, |r| r.app.clone());
    ui.set_fallback(config.fallback_to_speaker);
    ui.set_connected(true);
    let n = real.len();
    ui.set_status(switch_sound_core::t!("PipeWire · {} thiết bị", n).into());
}

/// Một hàng luồng (luồng thứ `nth` trên `total` luồng của cùng ứng dụng).
fn app_row(
    key: &str,
    nth: usize,
    total: usize,
    st: &Stream,
    targets: &[String],
    real: &[&Device],
    config: &Config,
) -> AppData {
    let base = st.display_name().to_string();
    let mut name = if total > 1 { format!("{base}  #{nth}") } else { base.clone() };
    // Dòng phụ: tiêu đề nội dung nếu ứng dụng cung cấp (VD: tên tab Firefox), không thì tên tiến trình.
    let mut sub = st
        .media_name
        .clone()
        .filter(|m| !m.is_empty() && m != "Playback" && !m.starts_with('/'))
        .unwrap_or_else(|| st.binary.clone().unwrap_or_default());
    if total > 1 {
        sub = switch_sound_core::t!("Luồng {}/{} · {}", nth, total, sub);
    }
    // Tab trình duyệt đã ghép qua Media Session: hiện tên bài, ca sĩ, ảnh bìa.
    let track = crate::media::info(st.index);
    let mut art = None;
    if let Some(t) = track.as_ref().filter(|t| !t.meta.title.is_empty()) {
        let m = &t.meta;
        let mut parts = vec![name.clone()];
        if !m.artist.is_empty() {
            parts.push(m.artist.clone());
        }
        if let Some(host) = m.url.as_deref().and_then(url_host) {
            parts.push(host);
        }
        name = m.title.clone();
        sub = parts.join(" · ");
        art = m.art.as_deref().and_then(load_art);
    }
    if st.corked {
        sub.push_str(&switch_sound_core::t!(" · tạm dừng"));
    }
    AppData {
        has_art: art.is_some(),
        art: art.unwrap_or_default(),
        tab_saved: track.as_ref().is_some_and(|t| t.remembered),
        key: key.into(),
        stream: st.index as i32,
        initial: base.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default().into(),
        name: name.into(),
        sub: sub.into(),
        tint: tint_for(key),
        volume: st.volume_percent as i32,
        muted: st.muted,
        pinned: config.rule_for(key).is_some(),
        multi: targets.len() > 1,
        route: targets
            .iter()
            .filter_map(|t| real.iter().find(|d| &d.name == t))
            .map(|d| d.short_label())
            .collect::<Vec<_>>()
            .join(" + ")
            .into(),
        first: nth == 1,
        chips: chips(real, targets),
    }
}

/// "https://www.youtube.com/watch?v=..." -> "youtube.com"
fn url_host(url: &str) -> Option<String> {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let host = rest.split(['/', '?', '#']).next()?.trim_start_matches("www.");
    (!host.is_empty()).then(|| host.to_string())
}

/// Ảnh bìa (file tạm do trình duyệt tải về); giữ trong bộ nhớ đệm theo đường dẫn.
fn load_art(path: &std::path::Path) -> Option<slint::Image> {
    thread_local! {
        static CACHE: RefCell<HashMap<std::path::PathBuf, slint::Image>> = Default::default();
    }
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if let Some(img) = c.get(path) {
            return Some(img.clone());
        }
        let img = slint::Image::load_from_path(path).ok()?;
        if c.len() > 64 {
            c.clear();
        }
        c.insert(path.to_path_buf(), img.clone());
        Some(img)
    })
}

/// Các nút chọn thiết bị, đánh dấu những thiết bị đang là đích.
fn chips(real: &[&Device], selected: &[String]) -> ModelRc<ChipData> {
    let v: Vec<ChipData> = real
        .iter()
        .map(|d| ChipData {
            name: d.name.as_str().into(),
            label: d.short_label().into(),
            kind: d.kind_key().into(),
            selected: selected.contains(&d.name),
        })
        .collect();
    ModelRc::new(VecModel::from(v))
}

/// Mở / thu gọn một nhóm (bấm vào hàng đầu nhóm).
pub fn toggle_group(ui: &AppWindow, key: &str) {
    let open = EXPANDED.with(|e| {
        let mut e = e.borrow_mut();
        if !e.remove(key) {
            e.insert(key.to_string());
            true
        } else {
            false
        }
    });
    let groups = ui.get_groups();
    if let Some(i) = groups.iter().position(|g| g.head.key == key) {
        if let Some(mut g) = groups.row_data(i) {
            g.expanded = open;
            groups.set_row_data(i, g);
        }
    }
}

/// Gom các hàng luồng thành nhóm theo ứng dụng; hàng đầu nhóm điều khiển chung.
fn build_groups(
    order: &[String],
    streams: &[Stream],
    rows: &[AppData],
    devices: &[Device],
    real: &[&Device],
    config: &Config,
) -> Vec<AppGroup> {
    order
        .iter()
        .filter_map(|key| {
            let members: Vec<AppData> = rows.iter().filter(|r| r.key.as_str() == key).cloned().collect();
            let first = members.first()?.clone();
            let count = members.len();
            if count == 1 {
                return Some(AppGroup {
                    head: first,
                    count: 1,
                    expanded: false,
                    mixed: false,
                    streams: ModelRc::new(VecModel::<AppData>::default()),
                });
            }
            let group_streams: Vec<&Stream> = streams.iter().filter(|s| &app_key(s) == key).collect();
            let sets: Vec<Vec<String>> = group_streams
                .iter()
                .map(|s| {
                    let mut t = routing::current_targets(s, devices);
                    t.sort();
                    t
                })
                .collect();
            let same = sets.windows(2).all(|w| w[0] == w[1]);
            let shared = if same { sets.first().cloned().unwrap_or_default() } else { Vec::new() };
            let base = group_streams[0].display_name().to_string();
            let bin = group_streams[0].binary.clone().unwrap_or_default();
            let mut head = first.clone();
            head.name = base.into();
            head.has_art = false;
            head.tab_saved = false;
            head.sub = switch_sound_core::t!("{} luồng · {}", count, bin).into();
            head.chips = chips(real, &shared);
            head.multi = shared.len() > 1;
            head.muted = group_streams.iter().all(|s| s.muted);
            head.volume = group_streams.iter().map(|s| s.volume_percent).max().unwrap_or(100) as i32;
            head.pinned = config.rule_for(key).is_some();
            let expanded = EXPANDED.with(|e| e.borrow().contains(key));
            Some(AppGroup {
                head,
                count: count as i32,
                expanded,
                mixed: !same,
                streams: ModelRc::new(VecModel::from(members)),
            })
        })
        .collect()
}

/// Như `sync`, nhưng giữ nguyên model con của nhóm để hàng con không bị tạo lại khi đang kéo.
fn sync_groups(model: &ModelRc<AppGroup>, new: Vec<AppGroup>) {
    let Some(vm) = model.as_any().downcast_ref::<VecModel<AppGroup>>() else { return };
    let same_shape = vm.row_count() == new.len()
        && new.iter().enumerate().all(|(i, n)| vm.row_data(i).map(|o| o.head.key == n.head.key).unwrap_or(false));
    if !same_shape {
        vm.set_vec(new);
        return;
    }
    for (i, mut n) in new.into_iter().enumerate() {
        let Some(old) = vm.row_data(i) else { continue };
        let fresh: Vec<AppData> = n.streams.iter().collect();
        sync(&old.streams, fresh, |a| a.stream.to_string().into());
        n.streams = old.streams.clone();
        vm.set_row_data(i, n);
    }
}

/// Cập nhật model tại chỗ khi cấu trúc không đổi, để không làm gián đoạn thao tác kéo.
fn sync<T: Clone + PartialEq + 'static>(model: &ModelRc<T>, new: Vec<T>, key: impl Fn(&T) -> SharedString) {
    let Some(vm) = model.as_any().downcast_ref::<VecModel<T>>() else { return };
    let same_shape = vm.row_count() == new.len()
        && new.iter().enumerate().all(|(i, n)| vm.row_data(i).map(|o| key(&o) == key(n)).unwrap_or(false));
    if same_shape {
        for (i, n) in new.into_iter().enumerate() {
            if vm.row_data(i).as_ref() != Some(&n) {
                vm.set_row_data(i, n);
            }
        }
    } else {
        vm.set_vec(new);
    }
}

fn device_detail(d: &Device) -> String {
    let mut parts = vec![d.output_label().to_string()];
    if d.kind == DeviceKind::Speaker {
        if let Some(p) = d.ports.iter().find(|p| p.kind == PortKind::Headphones) {
            parts.push(match p.plugged {
                Some(true) => switch_sound_core::t!("Jack tai nghe: đã cắm"),
                Some(false) => switch_sound_core::t!("Jack tai nghe: chưa cắm"),
                None => switch_sound_core::t!("Jack tai nghe"),
            });
        }
    }
    if d.running {
        parts.push(switch_sound_core::t!("đang phát"));
    }
    parts.join(" · ")
}

fn tint_for(key: &str) -> Color {
    const PALETTE: [u32; 6] = [0x2A3A5C, 0x1F4A33, 0x3A3570, 0x5A3A1C, 0x4A2A3F, 0x21424A];
    let h = key.bytes().fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
    Color::from_argb_encoded(0xFF00_0000 | PALETTE[(h as usize) % PALETTE.len()])
}
