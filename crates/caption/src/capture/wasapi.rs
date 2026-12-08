//! Thu âm một ứng dụng trên Windows: process loopback (Windows 10 2004 / build 19041+).
//!
//! `ActivateAudioInterfaceAsync(VAD\Process_Loopback)` với
//! `AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK` cho một `IAudioClient` chỉ nhận âm thanh của
//! tiến trình chỉ định (và các tiến trình con), không phụ thuộc thiết bị nó đang phát ra:
//! app bị chuyển thiết bị thì vẫn thu tiếp. Luồng (index của backend WASAPI) được đổi ra PID
//! qua `Backend::streams()`; luồng biến mất thì kết thúc với [`SOURCE_GONE`].
//!
//! Định dạng: xin thẳng f32 mono 16 kHz (`AUTOCONVERTPCM`, Windows tự chuyển); không được thì
//! dùng PCM 16 bit stereo 44,1 kHz như mẫu ApplicationLoopback của Microsoft rồi tự chuyển.

use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use windows::core::{implement, Interface, Ref, HRESULT};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::{
    ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioCaptureClient, IAudioClient, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_E_DEVICE_INVALIDATED,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIOCLIENT_ACTIVATION_PARAMS,
    AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
    AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
    VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVEFORMATEX, WAVE_FORMAT_PCM,
};
use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Com::BLOB;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::System::Variant::VT_BLOB;

use super::convert::{to_mono, Resampler, SampleFormat};
use super::{CaptureEvent, SOURCE_GONE};
use crate::SAMPLE_RATE;
use switch_sound_core::{t, AudioBackend, Backend};

/// Kiểm tra luồng còn tồn tại sau mỗi khoảng này.
const ALIVE_CHECK: Duration = Duration::from_secs(1);
/// Chờ kích hoạt process loopback tối đa.
const ACTIVATE_TIMEOUT: Duration = Duration::from_secs(5);
/// Bộ đệm của audio client (đơn vị 100 ns): 200 ms.
const BUFFER_HNS: i64 = 2_000_000;

fn err(what: &str, e: windows::core::Error) -> String {
    if e.code() == AUDCLNT_E_DEVICE_INVALIDATED {
        return SOURCE_GONE.into();
    }
    format!("{what}: {e}")
}

/// Handle sự kiện Win32, tự đóng khi drop.
struct Event(HANDLE);

impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Nhận thông báo `ActivateAudioInterfaceAsync` xong (gọi từ luồng khác của COM).
/// `#[implement]` tự khai báo `IAgileObject`, đúng yêu cầu của API này.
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
fn activate(pid: u32) -> Result<IAudioClient, String> {
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    // PROPVARIANT kiểu VT_BLOB trỏ vào `params` trên stack. ManuallyDrop: không bao giờ gọi
    // PropVariantClear (nó sẽ CoTaskMemFree con trỏ stack).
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
    .map_err(|e| err("ActivateAudioInterfaceAsync", e))?;

    let (m, c) = &*done;
    let guard = m.lock().unwrap_or_else(|e| e.into_inner());
    let (guard, timeout) = c
        .wait_timeout_while(guard, ACTIVATE_TIMEOUT, |finished| !*finished)
        .unwrap_or_else(|e| e.into_inner());
    if timeout.timed_out() && !*guard {
        return Err(t!("hết thời gian chờ kích hoạt thu âm ứng dụng"));
    }
    drop(guard);

    let mut hr = HRESULT(0);
    let mut unk = None;
    unsafe { op.GetActivateResult(&mut hr, &mut unk) }.map_err(|e| err("GetActivateResult", e))?;
    hr.ok().map_err(|e| err(&t!("thu âm ứng dụng (cần Windows 10 2004+)"), e))?;
    unk.ok_or_else(|| "GetActivateResult: null".to_string())?
        .cast::<IAudioClient>()
        .map_err(|e| err("IAudioClient", e))
    // `params` và `prop` sống tới hết hàm: API đã đọc xong khi kích hoạt hoàn tất.
}

/// Định dạng xin audio client.
#[derive(Clone, Copy)]
struct Format {
    rate: u32,
    channels: u16,
    sample: SampleFormat,
    /// Nhờ Windows tự chuyển định dạng.
    autoconvert: bool,
}

const FORMATS: [Format; 2] = [
    Format { rate: SAMPLE_RATE, channels: 1, sample: SampleFormat::F32, autoconvert: true },
    Format { rate: 44_100, channels: 2, sample: SampleFormat::I16, autoconvert: false },
];

fn wave_format(f: Format) -> WAVEFORMATEX {
    let bits: u16 = match f.sample {
        SampleFormat::F32 => 32,
        SampleFormat::I16 => 16,
    };
    let align = f.channels * bits / 8;
    WAVEFORMATEX {
        wFormatTag: match f.sample {
            SampleFormat::F32 => WAVE_FORMAT_IEEE_FLOAT as u16,
            SampleFormat::I16 => WAVE_FORMAT_PCM as u16,
        },
        nChannels: f.channels,
        nSamplesPerSec: f.rate,
        nAvgBytesPerSec: f.rate * align as u32,
        nBlockAlign: align,
        wBitsPerSample: bits,
        cbSize: 0,
    }
}

/// Kích hoạt và khởi tạo audio client với định dạng đầu tiên được chấp nhận.
fn open(pid: u32, event: &Event) -> Result<(IAudioClient, Format), String> {
    let mut last = String::new();
    for f in FORMATS {
        let client = activate(pid)?;
        let wf = wave_format(f);
        let mut flags = AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
        if f.autoconvert {
            flags |= AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        }
        match unsafe { client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, BUFFER_HNS, 0, &wf, None) } {
            Ok(()) => {
                unsafe { client.SetEventHandle(event.0) }.map_err(|e| err("SetEventHandle", e))?;
                return Ok((client, f));
            }
            Err(e) => last = err("IAudioClient::Initialize", e),
        }
    }
    Err(last)
}

/// Luồng còn trong danh sách của backend không (app chưa tắt / chưa đóng phiên âm thanh).
fn stream_pid(be: &mut Backend, stream: u32) -> Option<u32> {
    be.streams().ok()?.into_iter().find(|s| s.index == stream)?.pid
}

pub(super) fn run(stream: u32, _monitor: &str, tx: &Sender<CaptureEvent>, stop: &AtomicBool) -> Result<(), String> {
    // Kết nối backend trước: nó khởi tạo COM (MTA) cho luồng này và giữ tới khi thoát,
    // nên được drop sau cùng (khai báo trước mọi đối tượng COM khác).
    let mut be = Backend::connect("switch-sound-caption").map_err(|e| e.to_string())?;
    let pid = stream_pid(&mut be, stream).ok_or_else(|| SOURCE_GONE.to_string())?;

    let event = Event(unsafe { CreateEventW(None, false, false, None) }.map_err(|e| err("CreateEventW", e))?);
    let (client, fmt) = open(pid, &event)?;
    let capture: IAudioCaptureClient = unsafe { client.GetService() }.map_err(|e| err("IAudioCaptureClient", e))?;
    unsafe { client.Start() }.map_err(|e| err("IAudioClient::Start", e))?;

    let r = pump(&mut be, stream, &capture, fmt, &event, tx, stop);
    unsafe {
        let _ = client.Stop();
    }
    r
}

fn pump(
    be: &mut Backend,
    stream: u32,
    capture: &IAudioCaptureClient,
    fmt: Format,
    event: &Event,
    tx: &Sender<CaptureEvent>,
    stop: &AtomicBool,
) -> Result<(), String> {
    let frame_bytes = fmt.channels as usize
        * match fmt.sample {
            SampleFormat::F32 => 4,
            SampleFormat::I16 => 2,
        };
    let mut resampler = Resampler::new(fmt.rate, SAMPLE_RATE);
    let mut mono: Vec<f32> = Vec::new();
    let mut buf: Vec<f32> = Vec::with_capacity(SAMPLE_RATE as usize / 5);
    let mut checked = Instant::now();

    while !stop.load(Ordering::Relaxed) {
        // Chờ dữ liệu (tối đa 100 ms để còn kiểm tra cờ dừng).
        unsafe {
            WaitForSingleObject(event.0, 100);
        }
        loop {
            let n = unsafe { capture.GetNextPacketSize() }.map_err(|e| err("GetNextPacketSize", e))?;
            if n == 0 {
                break;
            }
            let mut data: *mut u8 = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            unsafe { capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None) }
                .map_err(|e| err("IAudioCaptureClient::GetBuffer", e))?;
            mono.clear();
            if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                mono.resize(frames as usize, 0.0);
            } else {
                // SAFETY: GetBuffer trả về `frames` khung liên tục, hợp lệ tới ReleaseBuffer.
                let bytes = unsafe { std::slice::from_raw_parts(data, frames as usize * frame_bytes) };
                to_mono(bytes, fmt.channels, fmt.sample, &mut mono);
            }
            unsafe { capture.ReleaseBuffer(frames) }.map_err(|e| err("IAudioCaptureClient::ReleaseBuffer", e))?;
            resampler.process(&mono, &mut buf);
        }

        if buf.len() >= (SAMPLE_RATE / 10) as usize && tx.send(CaptureEvent::Audio(std::mem::take(&mut buf))).is_err() {
            break; // phía nhận đã đóng
        }

        if checked.elapsed() >= ALIVE_CHECK {
            checked = Instant::now();
            if stream_pid(be, stream).is_none() {
                return Err(SOURCE_GONE.into());
            }
        }
    }
    Ok(())
}
