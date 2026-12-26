//! //! Validated owner window.

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{GetWindowThreadProcessId, IsWindow};

/// /// A handle to a window that exists in this process. Only [`Owner::validate`] creates it.
///
/// The handle is an integer; it can move between threads (Win32 window handles are process-wide).
/// It is validated again at the time of use; if the window closes in the meantime, the call returns
/// an error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Owner(isize);

impl Owner {
    /// `raw` is `None` if it is not a window living in this process.
    pub fn validate(raw: isize) -> Option<Self> {
        if raw == 0 {
            return None;
        }
        let hwnd = HWND(raw as *mut core::ffi::c_void);
        let mut pid = 0u32;
        // SAFETY: IsWindow and GetWindowThreadProcessId can be called with any handle value; with
        // an invalid value they return FALSE/0 and do not read the handle as memory. `pid` is a
        // local u32 living in this frame; the function only writes to it. GetCurrentProcessId takes
        // no parameters.
        let ours = unsafe {
            IsWindow(Some(hwnd)).as_bool()
                && GetWindowThreadProcessId(hwnd, Some(&mut pid)) != 0
                && pid == GetCurrentProcessId()
        };
        ours.then_some(Self(raw))
    }

    /// /// Handle, if still valid.
    pub(crate) fn live(self) -> Option<HWND> {
        Self::validate(self.0).map(|o| HWND(o.0 as *mut core::ffi::c_void))
    }
}

#[cfg(test)]
mod tests {
    use super::Owner;

    /// /// Real system call: an arbitrary integer or one belonging to another process is not
    /// treated as an owner.
    #[test]
    fn arbitrary_integers_are_not_trusted_as_owner_windows() {
        for raw in [0, -1, 1, 0x1234_5678, isize::MAX] {
            assert_eq!(Owner::validate(raw), None, "{raw:#x}");
        }
    }
}
