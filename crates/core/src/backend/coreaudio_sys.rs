//! Lớp bọc mỏng quanh API thuộc tính của Core Audio (`AudioObjectGetPropertyData`...):
//! đọc / ghi một giá trị, một mảng, một CFString; đổi OSStatus thành [`Error`].

use std::ffi::{c_char, c_int, c_void, CStr};
use std::mem::size_of;
use std::ptr::NonNull;

use objc2_core_audio::{
    kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject,
    AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize, AudioObjectHasProperty, AudioObjectID,
    AudioObjectIsPropertySettable, AudioObjectPropertyAddress, AudioObjectPropertyElement,
    AudioObjectPropertyScope, AudioObjectPropertySelector, AudioObjectSetPropertyData,
};
use objc2_core_foundation::{CFRetained, CFString};

use crate::error::{Error, Result};

/// Đối tượng hệ thống (`kAudioObjectSystemObject`).
pub const SYSTEM: AudioObjectID = kAudioObjectSystemObject as AudioObjectID;

pub fn addr(
    selector: AudioObjectPropertySelector,
    scope: AudioObjectPropertyScope,
    element: AudioObjectPropertyElement,
) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress { mSelector: selector, mScope: scope, mElement: element }
}

/// Địa chỉ phạm vi global, phần tử chính.
pub fn global(selector: AudioObjectPropertySelector) -> AudioObjectPropertyAddress {
    addr(selector, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain)
}

/// OSStatus dạng four-char nếu in được (VD: `'!obj'`), không thì số.
pub fn status_text(status: i32) -> String {
    let b = status.to_be_bytes();
    if b.iter().all(|c| c.is_ascii_graphic() || *c == b' ') {
        format!("'{}'", String::from_utf8_lossy(&b))
    } else {
        status.to_string()
    }
}

pub fn check(status: i32, what: impl FnOnce() -> String) -> Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(Error::Failed(format!("{} (OSStatus {})", what(), status_text(status))))
    }
}

pub fn has(obj: AudioObjectID, a: &AudioObjectPropertyAddress) -> bool {
    unsafe { AudioObjectHasProperty(obj, NonNull::from(a)) }
}

pub fn settable(obj: AudioObjectID, a: &AudioObjectPropertyAddress) -> bool {
    let mut out: u8 = 0;
    let st = unsafe { AudioObjectIsPropertySettable(obj, NonNull::from(a), NonNull::from(&mut out)) };
    st == 0 && out != 0
}

fn sel_name(a: &AudioObjectPropertyAddress) -> String {
    status_text(a.mSelector as i32)
}

/// Đọc một giá trị kiểu POD (u32, f32, f64, AudioObjectID, con trỏ...).
pub fn get<T: Copy>(obj: AudioObjectID, a: &AudioObjectPropertyAddress) -> Result<T> {
    let mut v = std::mem::MaybeUninit::<T>::zeroed();
    let mut size = size_of::<T>() as u32;
    let st = unsafe {
        AudioObjectGetPropertyData(
            obj,
            NonNull::from(a),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::new_unchecked(v.as_mut_ptr().cast::<c_void>()),
        )
    };
    check(st, || format!("đọc {} của #{}", sel_name(a), obj))?;
    if size as usize != size_of::<T>() {
        return Err(Error::Failed(format!("đọc {} của #{}: kích thước {}", sel_name(a), obj, size)));
    }
    Ok(unsafe { v.assume_init() })
}

/// Kích thước dữ liệu (byte) của thuộc tính.
pub fn size_of_prop(obj: AudioObjectID, a: &AudioObjectPropertyAddress) -> Result<u32> {
    let mut size = 0u32;
    let st = unsafe { AudioObjectGetPropertyDataSize(obj, NonNull::from(a), 0, std::ptr::null(), NonNull::from(&mut size)) };
    check(st, || format!("đọc kích thước {} của #{}", sel_name(a), obj))?;
    Ok(size)
}

/// Đọc thuộc tính dạng mảng (VD: danh sách AudioObjectID).
pub fn get_vec<T: Copy>(obj: AudioObjectID, a: &AudioObjectPropertyAddress) -> Result<Vec<T>> {
    let size = size_of_prop(obj, a)?;
    let n = size as usize / size_of::<T>();
    if n == 0 {
        return Ok(Vec::new());
    }
    let mut v: Vec<T> = Vec::with_capacity(n);
    let mut size = (n * size_of::<T>()) as u32;
    let st = unsafe {
        AudioObjectGetPropertyData(
            obj,
            NonNull::from(a),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::new_unchecked(v.as_mut_ptr().cast::<c_void>()),
        )
    };
    check(st, || format!("đọc {} của #{}", sel_name(a), obj))?;
    // Danh sách có thể ngắn lại giữa hai lần gọi.
    unsafe { v.set_len((size as usize / size_of::<T>()).min(n)) };
    Ok(v)
}

/// Đọc thuộc tính dạng khối byte có độ dài thay đổi (VD: AudioBufferList), căn theo u64.
pub fn get_bytes(obj: AudioObjectID, a: &AudioObjectPropertyAddress) -> Result<Vec<u64>> {
    let size = size_of_prop(obj, a)?;
    let mut buf = vec![0u64; (size as usize).div_ceil(8).max(1)];
    let mut size = size;
    let st = unsafe {
        AudioObjectGetPropertyData(
            obj,
            NonNull::from(a),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::new_unchecked(buf.as_mut_ptr().cast::<c_void>()),
        )
    };
    check(st, || format!("đọc {} của #{}", sel_name(a), obj))?;
    Ok(buf)
}

/// Đọc thuộc tính kiểu CFStringRef (tên, UID, bundle id). Core Audio trả về chuỗi đã retain
/// (+1), `CFRetained` sẽ release khi ra khỏi hàm.
pub fn get_string(obj: AudioObjectID, a: &AudioObjectPropertyAddress) -> Result<String> {
    let p: *const CFString = get(obj, a)?;
    let Some(p) = NonNull::new(p.cast_mut()) else {
        return Ok(String::new());
    };
    let s = unsafe { CFRetained::from_raw(p) };
    Ok(s.to_string())
}

/// Ghi một giá trị kiểu POD.
pub fn set<T: Copy>(obj: AudioObjectID, a: &AudioObjectPropertyAddress, v: &T) -> Result<()> {
    let st = unsafe {
        AudioObjectSetPropertyData(
            obj,
            NonNull::from(a),
            0,
            std::ptr::null(),
            size_of::<T>() as u32,
            NonNull::from(v).cast::<c_void>(),
        )
    };
    check(st, || format!("ghi {} của #{}", sel_name(a), obj))
}

/// Ghi một khối byte (struct có mảng độ dài thay đổi).
pub fn set_bytes(obj: AudioObjectID, a: &AudioObjectPropertyAddress, data: &[u8]) -> Result<()> {
    let st = unsafe {
        AudioObjectSetPropertyData(
            obj,
            NonNull::from(a),
            0,
            std::ptr::null(),
            data.len() as u32,
            NonNull::new_unchecked(data.as_ptr().cast_mut().cast::<c_void>()),
        )
    };
    check(st, || format!("ghi {} của #{}", sel_name(a), obj))
}

// libproc (có sẵn trong libSystem).
extern "C" {
    fn proc_pidpath(pid: c_int, buffer: *mut c_void, buffersize: u32) -> c_int;
    fn proc_name(pid: c_int, buffer: *mut c_void, buffersize: u32) -> c_int;
}

/// Đường dẫn file chạy của tiến trình.
pub fn process_path(pid: i32) -> Option<String> {
    let mut buf = [0u8; 4096]; // PROC_PIDPATHINFO_MAXSIZE
    let n = unsafe { proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    (n > 0).then(|| String::from_utf8_lossy(&buf[..n as usize]).into_owned())
}

/// Tên ngắn của tiến trình (tối đa 2*MAXCOMLEN ký tự).
pub fn process_name(pid: i32) -> Option<String> {
    let mut buf = [0u8; 256];
    let n = unsafe { proc_name(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if n <= 0 {
        return None;
    }
    let s = unsafe { CStr::from_ptr(buf.as_ptr().cast::<c_char>()) };
    Some(s.to_string_lossy().into_owned())
}
