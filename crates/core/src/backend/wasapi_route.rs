//! Phát một ứng dụng ra nhiều thiết bị trên Windows, ở chế độ người dùng (không driver).
//!
//! Windows chỉ cho mỗi ứng dụng phát ra một endpoint. Khi người dùng chọn từ 2 thiết bị:
//!
//! 1. **Thu** âm thanh của ứng dụng bằng process loopback
//!    (`AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK`, kèm tiến trình con — Windows 10 2004+).
//!    Process loopback thu theo tiến trình, không phụ thuộc endpoint ứng dụng đang phát ra.
//! 2. **Phát lại** ra từng thiết bị bằng một luồng `IAudioClient` chế độ shared; mỗi thiết bị có
//!    một [`Jitter`] (bộ đệm ~20 ms + resample thích ứng bù lệch đồng hồ giữa các card).
//! 3. **Bản gốc**: process loopback thu *sau* âm lượng / tắt tiếng của phiên (Volume Mixer), nên
//!    không thể tắt tiếng phiên được (bản thu cũng im). Thay vào đó đổi thiết bị riêng của ứng
//!    dụng (API như trang Cài đặt, xem `wasapi.rs`) sang:
//!    - một endpoint "đỗ" không ra loa (VB-Cable; hoặc thiết bị người dùng chỉ định qua biến
//!      môi trường `SWITCH_SOUND_PARK_DEVICE`, VD: Voicemeeter): mọi thiết bị chọn đều nhận bản
//!      sao, cùng một đường nên khớp nhau (cả âm thanh chậm khoảng 20–50 ms);
//!    - không có nơi đỗ: thiết bị đầu tiên trong danh sách (phát thẳng, không trễ); các thiết bị
//!      còn lại nhận bản sao, chậm hơn thiết bị đầu khoảng 20–50 ms.
//!
//!    Gỡ route thì đặt lại thiết bị riêng của ứng dụng như trước khi route.
//! 4. Process loopback không có (Windows cũ hơn 2004) mà đang đỗ vào VB-Cable: thu loopback của
//!    chính endpoint VB-Cable (mọi ứng dụng đang phát vào cable đều bị thu chung).
//!
//! Mỗi route một luồng làm việc (khởi tạo COM riêng); drop [`Route`] thì báo dừng và `join`.
//! Mọi đối tượng COM sinh ra và huỷ trong luồng đó.

use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::core::{implement, Interface, Ref, HRESULT, HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::{
    ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler,
    IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient, IAudioRenderClient,
    IMMDeviceEnumerator, MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
    AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVEFORMATEX,
    WAVEFORMATEXTENSIBLE,
};
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, BLOB, CLSCTX_ALL};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::System::Variant::VT_BLOB;

use super::wasapi::{ComGuard, PolicyFactory};
use super::wasapi_mix::{self as mix, Jitter, RoutePlan, SampleFormat};
use super::wasapi_util as util;
use crate::error::{Error, Result};

/// Độ trễ đệm mong muốn giữa bản thu và mỗi thiết bị phát.
const JITTER_MS: u32 = 20;
/// Bộ đệm đầy quá mức này (thiết bị phát bị treo...) thì bỏ phần cũ.
const JITTER_MAX_MS: u32 = 200;
/// Lượng âm thanh giữ sẵn trong buffer của thiết bị phát (tối thiểu; ít nhất 2 chu kỳ thiết bị).
const RENDER_QUEUE_MS: u32 = 20;
/// Kích thước buffer xin cho luồng phát / thu (đơn vị 100 ns).
const RENDER_BUFFER_HNS: i64 = 1_000_000;
const CAPTURE_BUFFER_HNS: i64 = 2_000_000;
/// Chờ dữ liệu thu tối đa mỗi vòng (ms) trước khi nạp tiếp cho thiết bị phát.
const WAIT_MS: u32 = 10;
/// Chờ kích hoạt process loopback / khởi động luồng làm việc tối đa.
const ACTIVATE_TIMEOUT: Duration = Duration::from_secs(5);
const START_TIMEOUT: Duration = Duration::from_secs(10);

fn debug() -> bool {
    std::env::var_os("SWITCH_SOUND_DEBUG").is_some()
}

type WinResult<T> = std::result::Result<T, String>;

fn werr(what: &str, e: windows::core::Error) -> String {
    format!("{what}: {e}")
}

// ---------------------------------------------------------------------------
// Route: một ứng dụng đang phát ra nhiều thiết bị
// ---------------------------------------------------------------------------

/// Một ứng dụng đang được phát ra nhiều thiết bị. Drop = dừng luồng làm việc, ứng dụng về lại
/// thiết bị riêng của nó như trước khi route.
pub struct Route {
    /// Index luồng (backend WASAPI).
    pub stream: u32,
    /// Index thiết bị gộp ảo mà luồng đang "phát vào".
    pub device_index: u32,
    /// Id endpoint các thiết bị đích (thứ tự như người dùng chọn).
    pub targets: Vec<String>,
    pub plan: RoutePlan,
    /// Lần cuối thấy luồng còn trong danh sách (để gỡ route của ứng dụng đã tắt).
    pub last_seen: Instant,
    stop: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Route {
    /// Bắt đầu phát tiến trình `pid` theo `plan`. Chờ luồng làm việc mở xong mọi thiết bị
    /// (lỗi thì trả về lỗi, ứng dụng không bị đổi thiết bị).
    pub fn start(stream: u32, pid: u32, device_index: u32, targets: Vec<String>, plan: RoutePlan) -> Result<Route> {
        let stop = Arc::new(AtomicBool::new(false));
        let alive = Arc::new(AtomicBool::new(true));
        let (tx, rx) = mpsc::channel();
        let thread = {
            let (plan, stop, alive) = (plan.clone(), stop.clone(), alive.clone());
            std::thread::Builder::new()
                .name(format!("switch-sound-route-{stream}"))
                .spawn(move || {
                    worker(pid, &plan, &tx, &stop);
                    alive.store(false, Ordering::SeqCst);
                })
                .map_err(|e| Error::Failed(format!("thread: {e}")))?
        };
        let mut route = Route {
            stream,
            device_index,
            targets,
            plan,
            last_seen: Instant::now(),
            stop,
            alive,
            thread: Some(thread),
        };
        match rx.recv_timeout(START_TIMEOUT) {
            Ok(Ok(())) => Ok(route),
            Ok(Err(e)) => Err(Error::Failed(crate::t!("phát ra nhiều thiết bị: {}", e))),
            Err(_) => {
                route.stop.store(true, Ordering::SeqCst);
                // Luồng làm việc kẹt khi khởi động: không chờ (drop không join được), để nó tự thoát.
                route.thread = None;
                Err(Error::Failed(crate::t!("phát ra nhiều thiết bị: hết thời gian chờ mở thiết bị")))
            }
        }
    }

    /// Luồng làm việc còn chạy (thiết bị bị rút hết / ứng dụng thoát... thì dừng).
    pub fn alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }
}

impl Drop for Route {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

// ---------------------------------------------------------------------------
// Luồng làm việc
// ---------------------------------------------------------------------------

fn worker(pid: u32, plan: &RoutePlan, ready: &mpsc::Sender<WinResult<()>>, stop: &AtomicBool) {
    // COM của luồng này; mọi đối tượng COM trong `run` được thả trước khi `_com` drop.
    let _com = match ComGuard::init() {
        Ok(c) => c,
        Err(e) => {
            let _ = ready.send(Err(e.to_string()));
            return;
        }
    };
    if let Err(e) = run(pid, plan, ready, stop) {
        if debug() {
            eprintln!("wasapi route pid {pid}: {e}");
        }
        // Lỗi khi khởi động: báo cho `Route::start`. Lỗi sau đó: không ai nhận, bỏ qua.
        let _ = ready.send(Err(e));
    }
}

/// Handle sự kiện Win32, tự đóng khi drop.
struct Event(HANDLE);

impl Event {
    fn new() -> WinResult<Self> {
        unsafe { CreateEventW(None, false, false, None) }.map(Event).map_err(|e| werr("CreateEventW", e))
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Bộ nhớ `CoTaskMemAlloc` (định dạng do `GetMixFormat` trả về), tự giải phóng.
struct CoWaveFormat(*mut WAVEFORMATEX);

impl Drop for CoWaveFormat {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CoTaskMemFree(Some(self.0 as *const c_void)) };
        }
    }
}

/// Định dạng của một luồng thu / phát.
#[derive(Debug, Clone, Copy)]
struct Format {
    rate: u32,
    channels: usize,
    sample: SampleFormat,
}

impl Format {
    fn block(&self) -> usize {
        self.channels * self.sample.bytes()
    }
}

/// Đọc định dạng (kể cả `WAVEFORMATEXTENSIBLE`). `None` nếu kiểu mẫu không hỗ trợ.
unsafe fn read_format(p: *const WAVEFORMATEX) -> Option<Format> {
    if p.is_null() {
        return None;
    }
    let wf = unsafe { p.read_unaligned() };
    let sub = if wf.wFormatTag == mix::WAVE_FORMAT_EXTENSIBLE && wf.cbSize >= 22 {
        let ext = p as *const WAVEFORMATEXTENSIBLE;
        let guid = unsafe { std::ptr::addr_of!((*ext).SubFormat).read_unaligned() };
        u16::try_from(guid.data1).ok()
    } else {
        None
    };
    let sample = mix::sample_format(wf.wFormatTag, wf.wBitsPerSample, sub)?;
    Some(Format { rate: wf.nSamplesPerSec, channels: wf.nChannels as usize, sample })
}

fn wave_format(rate: u32, channels: u16, sample: SampleFormat) -> WAVEFORMATEX {
    let bits = (sample.bytes() * 8) as u16;
    let align = channels * bits / 8;
    WAVEFORMATEX {
        wFormatTag: match sample {
            SampleFormat::F32 => mix::WAVE_FORMAT_IEEE_FLOAT,
            SampleFormat::I16 | SampleFormat::I32 => mix::WAVE_FORMAT_PCM,
        },
        nChannels: channels,
        nSamplesPerSec: rate,
        nAvgBytesPerSec: rate * align as u32,
        nBlockAlign: align,
        wBitsPerSample: bits,
        cbSize: 0,
    }
}

/// Định dạng xin cho luồng của Switch Sound: f32 stereo, Windows tự chuyển sang định dạng của
/// thiết bị (`AUTOCONVERTPCM`).
const AUTOCONVERT: u32 = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;

// --- Thu ----------------------------------------------------------------------

/// Nhận thông báo `ActivateAudioInterfaceAsync` xong (gọi từ luồng khác của COM).
#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Activated {
    done: Arc<(Mutex<bool>, Condvar)>,
}

impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
    fn ActivateCompleted(&self, _op: Ref<IActivateAudioInterfaceAsyncOperation>) -> windows::core::Result<()> {
        let (m, c) = &*self.done;
        *m.lock().unwrap_or_else(|e| e.into_inner()) = true;
        c.notify_all();
        Ok(())
    }
}

/// `IAudioClient` chỉ nhận âm thanh của tiến trình `pid` (kèm tiến trình con).
/// Giống `switch-sound-caption` (capture/wasapi.rs).
fn activate_process_loopback(pid: u32) -> WinResult<IAudioClient> {
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    // PROPVARIANT VT_BLOB trỏ vào `params` trên stack; ManuallyDrop: không gọi PropVariantClear.
    let prop = ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: PROPVARIANT_0_0_0 {
                    blob: BLOB {
                        cbSize: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                        pBlobData: &mut params as *mut AUDIOCLIENT_ACTIVATION_PARAMS as *mut u8,
                    },
                },
            }),
        },
    });

    let done = Arc::new((Mutex::new(false), Condvar::new()));
    let handler: IActivateAudioInterfaceCompletionHandler = Activated { done: done.clone() }.into();
    let op = unsafe {
        ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*prop as *const PROPVARIANT),
            &handler,
        )
    }
    .map_err(|e| werr("ActivateAudioInterfaceAsync", e))?;

    let (m, c) = &*done;
    let guard = m.lock().unwrap_or_else(|e| e.into_inner());
    let (guard, timeout) =
        c.wait_timeout_while(guard, ACTIVATE_TIMEOUT, |finished| !*finished).unwrap_or_else(|e| e.into_inner());
    if timeout.timed_out() && !*guard {
        return Err(crate::t!("hết thời gian chờ kích hoạt thu âm ứng dụng"));
    }
    drop(guard);

    let mut hr = HRESULT(0);
    let mut unk = None;
    unsafe { op.GetActivateResult(&mut hr, &mut unk) }.map_err(|e| werr("GetActivateResult", e))?;
    hr.ok().map_err(|e| werr(&crate::t!("thu âm ứng dụng (cần Windows 10 2004+)"), e))?;
    unk.ok_or_else(|| "GetActivateResult: null".to_string())?
        .cast::<IAudioClient>()
        .map_err(|e| werr("IAudioClient", e))
}

struct Capture {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    fmt: Format,
}

impl Capture {
    /// Thu tiến trình `pid`. `rate`: tần số mong muốn (của thiết bị phát đầu tiên).
    /// `cable`: endpoint VB-Cable đang đỗ bản gốc (dự phòng khi không có process loopback).
    fn open(
        pid: u32,
        rate: u32,
        cable: Option<&str>,
        enumerator: &IMMDeviceEnumerator,
        event: &Event,
    ) -> WinResult<Capture> {
        let tries = [
            (Format { rate, channels: 2, sample: SampleFormat::F32 }, AUTOCONVERT),
            // Như mẫu ApplicationLoopback của Microsoft (PCM 16 bit stereo 44,1 kHz).
            (Format { rate: 44_100, channels: 2, sample: SampleFormat::I16 }, 0),
            (Format { rate: 48_000, channels: 2, sample: SampleFormat::I16 }, 0),
        ];
        let mut last = String::new();
        for (fmt, extra) in tries {
            let client = match activate_process_loopback(pid) {
                Ok(c) => c,
                Err(e) => {
                    last = e;
                    break; // không có process loopback: thử cách khác bên dưới
                }
            };
            let wf = wave_format(fmt.rate, fmt.channels as u16, fmt.sample);
            let flags = AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK | extra;
            match unsafe { client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, CAPTURE_BUFFER_HNS, 0, &wf, None) } {
                Ok(()) => {
                    unsafe { client.SetEventHandle(event.0) }.map_err(|e| werr("SetEventHandle", e))?;
                    let capture = unsafe { client.GetService() }.map_err(|e| werr("IAudioCaptureClient", e))?;
                    return Ok(Capture { client, capture, fmt });
                }
                Err(e) => last = werr("IAudioClient::Initialize (process loopback)", e),
            }
        }
        match cable {
            Some(id) => Self::open_endpoint_loopback(id, enumerator).map_err(|e| format!("{last}; {e}")),
            None => Err(last),
        }
    }

    /// Thu loopback của cả một endpoint phát (VB-Cable). Không dùng sự kiện (loopback chế độ
    /// sự kiện chỉ chắc chắn có từ Windows 10 1703): vòng lặp tự hỏi mỗi [`WAIT_MS`].
    fn open_endpoint_loopback(id: &str, enumerator: &IMMDeviceEnumerator) -> WinResult<Capture> {
        let h = HSTRING::from(id);
        unsafe {
            let dev = enumerator.GetDevice(PCWSTR(h.as_ptr())).map_err(|e| werr("GetDevice", e))?;
            let client: IAudioClient = dev.Activate(CLSCTX_ALL, None).map_err(|e| werr("IAudioClient", e))?;
            let mixf = CoWaveFormat(client.GetMixFormat().map_err(|e| werr("GetMixFormat", e))?);
            let fmt = read_format(mixf.0).ok_or_else(|| "GetMixFormat: định dạng không hỗ trợ".to_string())?;
            client
                .Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, CAPTURE_BUFFER_HNS, 0, mixf.0, None)
                .map_err(|e| werr("IAudioClient::Initialize (loopback)", e))?;
            let capture = client.GetService().map_err(|e| werr("IAudioCaptureClient", e))?;
            Ok(Capture { client, capture, fmt })
        }
    }

    /// Lấy hết dữ liệu đang có, nối vào `out` dạng f32 stereo.
    fn drain(&self, out: &mut Vec<f32>) -> windows::core::Result<()> {
        loop {
            let n = unsafe { self.capture.GetNextPacketSize() }?;
            if n == 0 {
                return Ok(());
            }
            let mut data: *mut u8 = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            unsafe { self.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None) }?;
            if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                out.resize(out.len() + frames as usize * 2, 0.0);
            } else {
                // SAFETY: GetBuffer trả về `frames` khung liên tục, hợp lệ tới ReleaseBuffer.
                let bytes = unsafe { std::slice::from_raw_parts(data, frames as usize * self.fmt.block()) };
                mix::decode_stereo(bytes, self.fmt.channels, self.fmt.sample, out);
            }
            unsafe { self.capture.ReleaseBuffer(frames) }?;
        }
    }
}

// --- Phát ----------------------------------------------------------------------

struct Output {
    id: String,
    client: IAudioClient,
    render: IAudioRenderClient,
    fmt: Format,
    /// Giữ sẵn ngần này frame trong buffer của thiết bị.
    queue: u32,
    jitter: Jitter,
    stereo: Vec<f32>,
    scratch: Vec<f32>,
}

/// Tần số của định dạng chung của thiết bị (để xin bản thu cùng tần số, khỏi resample).
fn mix_rate(id: &str, enumerator: &IMMDeviceEnumerator) -> Option<u32> {
    let h = HSTRING::from(id);
    unsafe {
        let dev = enumerator.GetDevice(PCWSTR(h.as_ptr())).ok()?;
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None).ok()?;
        let mixf = CoWaveFormat(client.GetMixFormat().ok()?);
        Some(mixf.0.read_unaligned().nSamplesPerSec).filter(|&r| r > 0)
    }
}

impl Output {
    fn open(id: &str, in_rate: u32, enumerator: &IMMDeviceEnumerator) -> WinResult<Output> {
        let h = HSTRING::from(id);
        let dev = unsafe { enumerator.GetDevice(PCWSTR(h.as_ptr())) }.map_err(|e| werr("GetDevice", e))?;
        let activate = || unsafe { dev.Activate::<IAudioClient>(CLSCTX_ALL, None) }.map_err(|e| werr("IAudioClient", e));

        // 1) f32 stereo cùng tần số với bản thu, Windows tự chuyển (kênh, tần số, kiểu mẫu).
        let client = activate()?;
        let wf = wave_format(in_rate, 2, SampleFormat::F32);
        let (client, fmt) =
            match unsafe { client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUTOCONVERT, RENDER_BUFFER_HNS, 0, &wf, None) } {
                Ok(()) => (client, Format { rate: in_rate, channels: 2, sample: SampleFormat::F32 }),
                Err(_) => {
                    // 2) Định dạng chung của thiết bị; tự chuyển kênh / kiểu mẫu / tần số.
                    let client = activate()?;
                    unsafe {
                        let mixf = CoWaveFormat(client.GetMixFormat().map_err(|e| werr("GetMixFormat", e))?);
                        let fmt = read_format(mixf.0)
                            .ok_or_else(|| format!("{id}: định dạng thiết bị không hỗ trợ"))?;
                        client
                            .Initialize(AUDCLNT_SHAREMODE_SHARED, 0, RENDER_BUFFER_HNS, 0, mixf.0, None)
                            .map_err(|e| werr("IAudioClient::Initialize", e))?;
                        (client, fmt)
                    }
                }
            };
        let render: IAudioRenderClient = unsafe { client.GetService() }.map_err(|e| werr("IAudioRenderClient", e))?;
        let size = unsafe { client.GetBufferSize() }.map_err(|e| werr("GetBufferSize", e))?;
        let mut period: i64 = 0;
        let _ = unsafe { client.GetDevicePeriod(Some(&mut period as *mut i64), None) };
        let period_ms = (period / 10_000).max(0) as u32;
        let queue_ms = RENDER_QUEUE_MS.max(period_ms * 2);
        let queue = (fmt.rate as u64 * queue_ms as u64 / 1000).min(size as u64) as u32;
        Ok(Output {
            id: id.to_string(),
            client,
            render,
            fmt,
            queue,
            jitter: Jitter::new(in_rate, fmt.rate, JITTER_MS, JITTER_MAX_MS),
            stereo: Vec::new(),
            scratch: Vec::new(),
        })
    }

    /// Nạp thêm cho đủ [`Output::queue`] frame trong buffer của thiết bị.
    fn feed(&mut self) -> windows::core::Result<()> {
        let pad = unsafe { self.client.GetCurrentPadding() }?;
        let want = self.queue.saturating_sub(pad);
        if want == 0 {
            return Ok(());
        }
        let data = unsafe { self.render.GetBuffer(want) }?;
        self.stereo.clear();
        self.jitter.pull(want as usize, &mut self.stereo);
        // SAFETY: GetBuffer trả về chỗ cho đúng `want` frame, hợp lệ tới ReleaseBuffer.
        let dst = unsafe { std::slice::from_raw_parts_mut(data, want as usize * self.fmt.block()) };
        mix::encode(&self.stereo, self.fmt.channels, self.fmt.sample, &mut self.scratch, dst);
        unsafe { self.render.ReleaseBuffer(want, 0) }
    }
}

/// Đặt lại thiết bị riêng của ứng dụng khi gỡ route.
struct Restore<'a> {
    policy: &'a PolicyFactory,
    pid: u32,
    prev: Option<String>,
}

impl Drop for Restore<'_> {
    fn drop(&mut self) {
        let r = match &self.prev {
            Some(p) => self.policy.set(self.pid, p),
            None => self.policy.clear(self.pid),
        };
        if let Err(e) = r {
            if debug() {
                eprintln!("wasapi route pid {}: đặt lại thiết bị: {e}", self.pid);
            }
        }
    }
}

fn run(pid: u32, plan: &RoutePlan, ready: &mpsc::Sender<WinResult<()>>, stop: &AtomicBool) -> WinResult<()> {
    let enumerator: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.map_err(|e| werr("IMMDeviceEnumerator", e))?;
    let event = Event::new()?;

    // Mở mọi thứ trước khi đổi thiết bị của ứng dụng: lỗi thì ứng dụng không bị ảnh hưởng.
    let rate = plan.copies.first().and_then(|id| mix_rate(id, &enumerator)).unwrap_or(48_000);
    let cable = plan.parked.then_some(plan.direct.as_str());
    let capture = Capture::open(pid, rate, cable, &enumerator, &event)?;
    let mut outputs = Vec::new();
    for id in &plan.copies {
        outputs.push(Output::open(id, capture.fmt.rate, &enumerator)?);
    }

    let policy = PolicyFactory::get().map_err(|e| e.to_string())?;
    // Thiết bị riêng trước đó; bỏ qua nếu chính là nơi đỗ (lần trước app bị tắt đột ngột).
    let prev = policy
        .persisted(pid)
        .ok()
        .flatten()
        .filter(|p| !(plan.parked && util::endpoint_from_persisted(p) == Some(plan.direct.as_str())));
    policy.set(pid, &util::persisted_device_id(&plan.direct)).map_err(|e| e.to_string())?;
    let restore = Restore { policy: &policy, pid, prev };

    unsafe {
        for o in &mut outputs {
            o.feed().map_err(|e| werr("IAudioRenderClient", e))?; // im lặng (đang chờ đủ đệm)
            o.client.Start().map_err(|e| werr("IAudioClient::Start", e))?;
        }
        capture.client.Start().map_err(|e| werr("IAudioClient::Start (capture)", e))?;
    }
    let _ = ready.send(Ok(()));
    if debug() {
        eprintln!(
            "wasapi route pid {pid}: thu {:?}, phát ra {} thiết bị, bản gốc -> {} ({})",
            capture.fmt,
            outputs.len(),
            plan.direct,
            if plan.parked { "đỗ" } else { "phát thẳng" }
        );
    }

    let r = pump(&capture, &mut outputs, &event, stop);

    drop(restore); // ứng dụng về thiết bị cũ trước, rồi mới dừng bản sao (đỡ hụt tiếng)
    unsafe {
        let _ = capture.client.Stop();
        for o in &outputs {
            let _ = o.client.Stop();
        }
    }
    r
}

fn pump(capture: &Capture, outputs: &mut Vec<Output>, event: &Event, stop: &AtomicBool) -> WinResult<()> {
    let mut buf: Vec<f32> = Vec::new();
    let mut logged = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        unsafe {
            WaitForSingleObject(event.0, WAIT_MS);
        }
        buf.clear();
        capture.drain(&mut buf).map_err(|e| werr(&crate::t!("thu âm ứng dụng"), e))?;
        for o in outputs.iter_mut() {
            o.jitter.push(&buf);
        }
        // Thiết bị lỗi (VD: rút ra, AUDCLNT_E_DEVICE_INVALIDATED): bỏ, các thiết bị khác phát tiếp.
        outputs.retain_mut(|o| match o.feed() {
            Ok(()) => true,
            Err(e) => {
                if debug() {
                    eprintln!("wasapi route: bỏ thiết bị {}: {e}", o.id);
                }
                false
            }
        });
        if outputs.is_empty() {
            return Err(crate::t!("không còn thiết bị phát nào"));
        }
        if debug() && logged.elapsed() >= Duration::from_secs(10) {
            logged = Instant::now();
            for o in outputs.iter() {
                eprintln!(
                    "wasapi route {}: đệm {}/{} frame, bù {:+.4}%, {:?}",
                    o.id,
                    o.jitter.fill(),
                    o.jitter.target(),
                    o.jitter.correction() * 100.0,
                    o.jitter.stats
                );
            }
        }
    }
    Ok(())
}
