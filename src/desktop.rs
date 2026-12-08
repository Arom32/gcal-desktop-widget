//! 위젯을 '바탕화면 스티커'처럼 만드는 Win32 처리.
//!
//! - 소유자를 바탕화면(Progman)으로 지정: Win+D(바탕화면 보기)에도 숨지 않는다.
//! - 평소에는 WS_EX_NOACTIVATE: 클릭해도 활성화되지 않아 다른 창 위로 올라오지 않는다.
//! - 항상 HWND_BOTTOM: 모든 일반 창보다 아래.

use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GWL_EXSTYLE, GWLP_HWNDPARENT, GetWindowLongPtrW, HWND_BOTTOM, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, WS_EX_NOACTIVATE,
};

/// 창 핸들. HWND 포인터 대신 정수로 들고 있는다.
#[derive(Clone, Copy)]
pub struct Hwnd(isize);

impl Hwnd {
    pub fn from_creation_context(cc: &eframe::CreationContext<'_>) -> Option<Self> {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        match cc.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(h) => Some(Self(h.hwnd.get())),
            _ => None,
        }
    }

    fn raw(self) -> windows_sys::Win32::Foundation::HWND {
        self.0 as _
    }

    /// 소유자를 바탕화면으로 바꿔 Win+D에도 남게 한다.
    pub fn pin_to_desktop(self) {
        let class: Vec<u16> = "Progman\0".encode_utf16().collect();
        unsafe {
            let progman = FindWindowW(class.as_ptr(), std::ptr::null());
            if !progman.is_null() {
                SetWindowLongPtrW(self.raw(), GWLP_HWNDPARENT, progman as isize);
            }
        }
    }

    /// `keyboard = true`면 일반 창처럼 활성화돼 키보드 입력을 받는다(설정·편집 중).
    /// `false`면 클릭만 받고 활성화되지 않는다(평소).
    pub fn set_keyboard(self, keyboard: bool) {
        unsafe {
            let ex = GetWindowLongPtrW(self.raw(), GWL_EXSTYLE);
            let flag = WS_EX_NOACTIVATE as isize;
            let new = if keyboard { ex & !flag } else { ex | flag };
            if new != ex {
                SetWindowLongPtrW(self.raw(), GWL_EXSTYLE, new);
            }
            if keyboard {
                SetForegroundWindow(self.raw());
            }
        }
        self.send_to_bottom();
    }

    pub fn send_to_bottom(self) {
        unsafe {
            SetWindowPos(
                self.raw(),
                HWND_BOTTOM,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

/// 지금 쓰지 않는 메모리 페이지를 Windows에 돌려준다(작업 집합 비우기).
/// 필요하면 다시 올라오므로 동작에는 영향이 없다.
pub fn trim_memory() {
    unsafe {
        SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}
