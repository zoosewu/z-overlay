use std::ffi::{OsStr, OsString, c_void};
use std::mem::zeroed;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{CloseHandle, HWND, INVALID_HANDLE_VALUE, LPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits,
    GetObjectW, HBITMAP, ReleaseDC,
};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::Shell::{SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGetFileInfoW};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, EnumWindows, GetIconInfo, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, ICONINFO, IsWindowVisible,
};
use z_overlay::Result;

#[derive(Clone)]
pub struct ProcessChoice {
    title: String,
    name: String,
    path: Option<PathBuf>,
}

impl ProcessChoice {
    pub fn identity(&self) -> String {
        identity(self.path.as_deref(), &self.name)
    }

    pub fn window_title(&self) -> &str {
        &self.title
    }

    pub fn file_name(&self) -> &str {
        &self.name
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }
}

/// An icon as straight (not premultiplied) RGBA rows, top row first.
pub struct IconPixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

pub struct ProcessIdentity {
    pub name: String,
    pub path: Option<PathBuf>,
}

impl ProcessIdentity {
    /// What a managed application stores to recognise this process.
    pub fn identity(&self) -> String {
        identity(self.path.as_deref(), &self.name)
    }
}

fn identity(path: Option<&Path>, name: &str) -> String {
    path.map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| name.to_string())
}

pub unsafe fn enumerate_processes() -> Result<Vec<ProcessChoice>> {
    let mut processes = Vec::<ProcessChoice>::new();
    if EnumWindows(Some(enum_window), &mut processes as *mut _ as isize) == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    processes.sort_by_key(|choice| choice.identity().to_lowercase());
    // Windows come in z-order, so the stable sort keeps the topmost window's title.
    processes.dedup_by(|a, b| a.identity().eq_ignore_ascii_case(&b.identity()));
    Ok(processes)
}

unsafe extern "system" fn enum_window(hwnd: HWND, lparam: LPARAM) -> i32 {
    if IsWindowVisible(hwnd) == 0 {
        return 1;
    }
    let mut pid = 0;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid == 0 || pid == GetCurrentProcessId() {
        return 1;
    }
    let Some(identity) = process_identity(pid) else {
        return 1;
    };
    let title = window_text(hwnd);
    let processes = &mut *(lparam as *mut Vec<ProcessChoice>);
    processes.push(ProcessChoice {
        title,
        name: identity.name,
        path: identity.path,
    });
    1
}

pub unsafe fn process_identity(pid: u32) -> Option<ProcessIdentity> {
    let path = process_path(pid);
    let name = path
        .as_deref()
        .and_then(Path::file_name)
        .map(|name| name.to_string_lossy().into_owned())
        .or_else(|| process_name(pid))?;
    Some(ProcessIdentity { name, path })
}

unsafe fn process_path(pid: u32) -> Option<PathBuf> {
    let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if process.is_null() {
        return None;
    }
    let mut buffer = vec![0u16; 32_768];
    let mut length = buffer.len() as u32;
    let ok = QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut length);
    CloseHandle(process);
    (ok != 0).then(|| PathBuf::from(OsString::from_wide(&buffer[..length as usize])))
}

unsafe fn process_name(pid: u32) -> Option<String> {
    let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
    if snapshot == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut entry: PROCESSENTRY32W = zeroed();
    entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
    let mut found = None;
    if Process32FirstW(snapshot, &mut entry) != 0 {
        loop {
            if entry.th32ProcessID == pid {
                found = Some(wide_array_to_string(&entry.szExeFile));
                break;
            }
            if Process32NextW(snapshot, &mut entry) == 0 {
                break;
            }
        }
    }
    CloseHandle(snapshot);
    found
}

unsafe fn window_text(hwnd: HWND) -> String {
    let length = GetWindowTextLengthW(hwnd);
    if length <= 0 {
        return String::new();
    }
    let mut buffer = vec![0u16; length as usize + 1];
    let copied = GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32);
    String::from_utf16_lossy(&buffer[..copied.max(0) as usize])
}

fn wide_array_to_string(value: &[u16]) -> String {
    let length = value
        .iter()
        .position(|character| *character == 0)
        .unwrap_or(value.len());
    String::from_utf16_lossy(&value[..length])
}

/// The product name from the executable's version resource, falling back to its
/// file description. Windows components all share the product name "Microsoft®
/// Windows® Operating System", so for them the description is the useful one.
pub fn product_name(path: &Path) -> Option<String> {
    let path = wide_os(path.as_os_str());
    unsafe {
        let size = GetFileVersionInfoSizeW(path.as_ptr(), null_mut());
        if size == 0 || size > 4 * 1024 * 1024 {
            return None;
        }
        let mut data = vec![0u32; (size as usize).div_ceil(4)];
        if GetFileVersionInfoW(path.as_ptr(), 0, size, data.as_mut_ptr().cast()) == 0 {
            return None;
        }
        let query = |key: &str, binary: bool| -> Option<&[u16]> {
            let mut pointer = null_mut();
            let mut length = 0;
            let key = wide_os(OsStr::new(key));
            if VerQueryValueW(
                data.as_ptr().cast(),
                key.as_ptr(),
                &mut pointer,
                &mut length,
            ) == 0
                || pointer.is_null()
            {
                return None;
            }
            // Translation reports bytes; StringFileInfo reports UTF-16 code units.
            let count = if binary { length / 2 } else { length } as usize;
            let address = pointer as usize;
            let range = data.as_ptr_range();
            if !address.is_multiple_of(2)
                || address < range.start as usize
                || address.checked_add(count * 2)? > range.end as usize
            {
                return None;
            }
            Some(std::slice::from_raw_parts(pointer.cast(), count))
        };
        for pair in query(r"\VarFileInfo\Translation", true)?.as_chunks::<2>().0 {
            for field in ["ProductName", "FileDescription"] {
                let key = format!(r"\StringFileInfo\{:04x}{:04x}\{field}", pair[0], pair[1]);
                if let Some(value) = query(&key, false) {
                    let name = wide_array_to_string(value);
                    let name = name.trim();
                    // Some Windows files, charmap.exe among them, spell the sign "Â®".
                    let windows = name.replace('Â', "").starts_with("Microsoft® Windows");
                    if !name.is_empty() && !windows {
                        return Some(name.into());
                    }
                }
            }
        }
        None
    }
}

/// The large shell icon of a file.
pub fn file_icon(path: &Path) -> Option<IconPixels> {
    let path = wide_os(path.as_os_str());
    unsafe {
        // The shell needs COM on the calling thread. Initialising it again is
        // harmless, and it stays initialised for the life of the UI thread.
        CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED as u32);
        let mut info: SHFILEINFOW = zeroed();
        let found = SHGetFileInfoW(
            path.as_ptr(),
            0,
            &mut info,
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        );
        if found == 0 || info.hIcon.is_null() {
            return None;
        }
        let mut icon: ICONINFO = zeroed();
        let pixels = if GetIconInfo(info.hIcon, &mut icon) != 0 {
            let pixels = icon_pixels(icon.hbmColor, icon.hbmMask);
            DeleteObject(icon.hbmColor);
            DeleteObject(icon.hbmMask);
            pixels
        } else {
            None
        };
        DestroyIcon(info.hIcon);
        pixels
    }
}

unsafe fn icon_pixels(color: HBITMAP, mask: HBITMAP) -> Option<IconPixels> {
    if color.is_null() {
        return None;
    }
    let mut bitmap: BITMAP = zeroed();
    if GetObjectW(
        color,
        size_of::<BITMAP>() as i32,
        &mut bitmap as *mut _ as *mut c_void,
    ) == 0
    {
        return None;
    }
    let (width, height) = (bitmap.bmWidth, bitmap.bmHeight);
    if width <= 0 || height <= 0 || width > 256 || height > 256 {
        return None;
    }
    let mut bgra = bitmap_bgra(color, width, height)?;
    // Icons without an alpha channel take their transparency from the mask,
    // where white marks the transparent pixels.
    if bgra.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 0) {
        let mask = bitmap_bgra(mask, width, height)?;
        for (pixel, mask) in bgra
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(mask.as_chunks::<4>().0)
        {
            pixel[3] = if mask[0] == 0 { 255 } else { 0 };
        }
    }
    for pixel in bgra.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Some(IconPixels {
        width: width as u32,
        height: height as u32,
        rgba: bgra,
    })
}

unsafe fn bitmap_bgra(bitmap: HBITMAP, width: i32, height: i32) -> Option<Vec<u8>> {
    if bitmap.is_null() {
        return None;
    }
    let mut header: BITMAPINFO = zeroed();
    header.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width,
        // Negative height asks for the top row first.
        biHeight: -height,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        ..zeroed()
    };
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    let screen = GetDC(null_mut());
    let copied = GetDIBits(
        screen,
        bitmap,
        0,
        height as u32,
        pixels.as_mut_ptr().cast(),
        &mut header,
        DIB_RGB_COLORS,
    );
    ReleaseDC(null_mut(), screen);
    (copied == height).then_some(pixels)
}

fn wide_os(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain(Some(0)).collect()
}
