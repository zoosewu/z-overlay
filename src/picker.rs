//! The window picker: hold the button, drag onto a window, release.

use std::mem::zeroed;
use std::ptr::{null, null_mut};
use std::sync::Once;
use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::{
    CombineRgn, CreateRectRgn, CreateSolidBrush, DeleteObject, RGN_DIFF, SetWindowRgn,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VIRTUAL_KEY, VK_ESCAPE, VK_LBUTTON, VK_RBUTTON,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GA_ROOT, GetAncestor, GetClassNameW,
    GetCursorPos, GetSystemMetrics, GetWindowRect, GetWindowThreadProcessId, HWND_BOTTOM, HWND_TOP,
    HWND_TOPMOST, IDC_CROSS, LWA_ALPHA, LoadCursorW, RegisterClassW, SM_SWAPBUTTON, SW_HIDE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SetCursor, SetForegroundWindow,
    SetLayeredWindowAttributes, SetWindowPos, ShowWindow, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
    WindowFromPoint,
};

const FRAME_CLASS: &str = "z-overlay.PickerFrame";
// COLORREF is 0x00BBGGRR: the Windows accent blue, #0078D4.
const FRAME_COLOR: u32 = 0x00D4_7800;
const FRAME_WIDTH: i32 = 4;
// How far the pointer travels before a press counts as a drag, in unscaled pixels. Well
// past a shaky click, which would otherwise pick whatever is behind this window.
const DRAG_DISTANCE: i32 = 24;
// The desktop, the taskbar, and the stand-in Windows draws over a hung window.
const SHELL_CLASSES: [&str; 5] = [
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "Ghost",
];

pub enum Drag {
    Held,
    /// Released over a window of this process.
    Picked(u32),
    /// Released over nothing that can be picked, or cancelled.
    Ended,
}

/// One drag, from pressing the button until the picker is dropped.
pub struct Picker {
    owner: HWND,
    frame: HWND,
    origin: POINT,
    // Whether the owner has made way for the windows behind it.
    dragging: bool,
    target: HWND,
}

impl Picker {
    /// `None` unless the primary mouse button is held, as when the button was
    /// pressed from the keyboard.
    pub fn start(owner: HWND) -> Option<Self> {
        unsafe {
            if !key_down(primary_button()) {
                return None;
            }
            let mut origin: POINT = zeroed();
            GetCursorPos(&mut origin);
            Some(Self {
                owner,
                frame: create_frame(),
                origin,
                dragging: false,
                target: null_mut(),
            })
        }
    }

    pub fn poll(&mut self) -> Drag {
        unsafe {
            // With the buttons swapped, the other one is the left button.
            let primary = primary_button();
            let secondary = VK_LBUTTON + VK_RBUTTON - primary;
            if key_down(VK_ESCAPE) || key_down(secondary) {
                return Drag::Ended;
            }
            let held = key_down(primary);
            let mut point: POINT = zeroed();
            GetCursorPos(&mut point);
            // The pointer is captured by this window, so this is the cursor everywhere.
            SetCursor(LoadCursorW(null_mut(), IDC_CROSS));
            if !self.dragging {
                if !held {
                    return Drag::Ended;
                }
                let distance = self.scaled(DRAG_DISTANCE);
                if (point.x - self.origin.x).abs() < distance
                    && (point.y - self.origin.y).abs() < distance
                {
                    return Drag::Held;
                }
                self.dragging = true;
                SetWindowPos(
                    self.owner,
                    HWND_BOTTOM,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            let found = window_at(point);
            if !held {
                return found.map_or(Drag::Ended, |(_, pid)| Drag::Picked(pid));
            }
            let target = found.map_or(null_mut(), |(window, _)| window);
            if target != self.target {
                self.target = target;
                if target.is_null() {
                    ShowWindow(self.frame, SW_HIDE);
                } else {
                    self.outline(target);
                }
            }
            Drag::Held
        }
    }

    fn scaled(&self, pixels: i32) -> i32 {
        let dpi = unsafe { GetDpiForWindow(self.owner) } as i32;
        pixels * dpi.max(96) / 96
    }

    unsafe fn outline(&self, window: HWND) {
        let mut rect: RECT = zeroed();
        // The window rectangle includes invisible resize borders; DWM knows the visible edges.
        if DwmGetWindowAttribute(
            window,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            (&raw mut rect).cast(),
            size_of::<RECT>() as u32,
        ) != 0
        {
            GetWindowRect(window, &mut rect);
        }
        let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
        let border = self.scaled(FRAME_WIDTH);
        let region = CreateRectRgn(0, 0, width, height);
        let hole = CreateRectRgn(border, border, width - border, height - border);
        CombineRgn(region, region, hole, RGN_DIFF);
        DeleteObject(hole);
        // The system owns the region from here.
        SetWindowRgn(self.frame, region, 1);
        SetWindowPos(
            self.frame,
            HWND_TOPMOST,
            rect.left,
            rect.top,
            width,
            height,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
}

impl Drop for Picker {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.frame);
            if self.dragging {
                SetWindowPos(self.owner, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
                SetForegroundWindow(self.owner);
            }
        }
    }
}

/// The top-level window under a point and its process. The top level is what comes
/// to the foreground, so it is what a managed application is matched against.
unsafe fn window_at(point: POINT) -> Option<(HWND, u32)> {
    let window = GetAncestor(WindowFromPoint(point), GA_ROOT);
    if window.is_null() {
        return None;
    }
    let mut pid = 0;
    GetWindowThreadProcessId(window, &mut pid);
    if pid == 0 || pid == GetCurrentProcessId() {
        return None;
    }
    let mut class = [0u16; 64];
    let length = GetClassNameW(window, class.as_mut_ptr(), class.len() as i32);
    let class = String::from_utf16_lossy(&class[..length.max(0) as usize]);
    (!SHELL_CLASSES.contains(&class.as_str())).then_some((window, pid))
}

/// The hollow window drawn around the target. Clicks and hit tests pass through it.
unsafe fn create_frame() -> HWND {
    static REGISTER: Once = Once::new();
    let class: Vec<u16> = FRAME_CLASS.encode_utf16().chain(Some(0)).collect();
    let instance = GetModuleHandleW(null());
    REGISTER.call_once(|| {
        let mut definition: WNDCLASSW = zeroed();
        definition.lpfnWndProc = Some(DefWindowProcW);
        definition.hInstance = instance;
        definition.hbrBackground = CreateSolidBrush(FRAME_COLOR);
        definition.lpszClassName = class.as_ptr();
        RegisterClassW(&definition);
    });
    let frame = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        class.as_ptr(),
        null(),
        WS_POPUP,
        0,
        0,
        0,
        0,
        null_mut(),
        null_mut(),
        instance,
        null(),
    );
    SetLayeredWindowAttributes(frame, 0, 255, LWA_ALPHA);
    frame
}

unsafe fn primary_button() -> VIRTUAL_KEY {
    if GetSystemMetrics(SM_SWAPBUTTON) != 0 {
        VK_RBUTTON
    } else {
        VK_LBUTTON
    }
}

unsafe fn key_down(key: VIRTUAL_KEY) -> bool {
    GetAsyncKeyState(key.into()) < 0
}
