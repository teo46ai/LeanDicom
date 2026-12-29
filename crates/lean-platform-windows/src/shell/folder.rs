//! Folder and file selection with `IFileOpenDialog`.

use std::ffi::OsString;
use std::marker::PhantomData;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

use windows::Win32::Foundation::ERROR_CANCELLED;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
    CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    FOS_DONTADDTORECENT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR,
    FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, IShellItem,
    SIGDN_FILESYSPATH,
};
use windows::core::{HRESULT, HSTRING, PWSTR, w};

use super::Owner;

/// Picker error. The message does not include a path; the HRESULT is for diagnostics only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickError {
    /// The owner window no longer exists.
    OwnerGone,
    /// COM or Shell call failed.
    Com(i32),
}

impl PickError {
    pub fn message(self) -> String {
        match self {
            Self::OwnerGone => "The folder picker could not be opened: the main window was not \
                                found."
                .into(),
            Self::Com(hr) => format!("Folder picker unavailable (0x{:08X}).", hr as u32),
        }
    }
}

fn com(e: windows::core::Error) -> PickError {
    PickError::Com(e.code().0)
}

/// The STA on this thread; on drop, `CoUninitialize`. `!Send`: cannot move to another thread.
struct Apartment(PhantomData<*const ()>);

impl Apartment {
    fn enter() -> Result<Self, PickError> {
        // SAFETY: Reserved parameter is `None`. Success (S_OK or S_FALSE) must always be balanced
        // by a `CoUninitialize` on this thread; `Drop` does that. On failure (e.g.
        // RPC_E_CHANGED_MODE) no object is created, so `CoUninitialize` is not called.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        if hr.is_err() {
            return Err(PickError::Com(hr.0));
        }
        Ok(Self(PhantomData))
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: Created only after a successful `CoInitializeEx`; since it is `!Send`, it is
        // dropped on the same thread. COM objects created in this scope are dropped before it (see
        // `pick_folder`).
        unsafe { CoUninitialize() };
    }
}

/// UTF-16 string allocated with `CoTaskMemAlloc`, owned by us.
struct TaskString(PWSTR);

impl TaskString {
    fn to_os(&self) -> OsString {
        // SAFETY: `GetDisplayName` returned a valid NUL-terminated string on success; the memory is
        // not freed until this object is dropped. `as_wide` reads up to the NUL, and the slice is
        // copied within this call.
        OsString::from_wide(unsafe { self.0.as_wide() })
    }
}

impl Drop for TaskString {
    fn drop(&mut self) {
        // SAFETY: The pointer is CoTaskMem memory returned by `IShellItem::GetDisplayName`, owned
        // by the caller; it is freed only here, once.
        unsafe { CoTaskMemFree(Some(self.0.0 as *const core::ffi::c_void)) };
    }
}

/// Modal folder picker. `Ok(None)`: the user cancelled (not an error).
///
/// Blocks the calling thread until it closes; do not call it on the UI thread. Adding to recent
/// items is disabled (`FOS_DONTADDTORECENT`) and the working directory is not changed
/// (`FOS_NOCHANGEDIR`); no extra guarantee is given about the Shell's own history behavior.
pub fn pick_folder(owner: Owner) -> Result<Option<PathBuf>, PickError> {
    pick(owner, None)
}

/// Modal file picker under the same rules; the file must exist. All files are offered: a DICOM file
/// often has no ending, and whoever opens the file looks at its content.
pub fn pick_file(owner: Owner, title: &str) -> Result<Option<PathBuf>, PickError> {
    pick(owner, Some(HSTRING::from(title)))
}

fn pick(owner: Owner, file: Option<HSTRING>) -> Result<Option<PathBuf>, PickError> {
    // Declaration order is the reverse of drop order: COM objects are dropped before the scope.
    let _apartment = Apartment::enter()?;
    // SAFETY: The STA is open on this thread. The CLSID is constant; the returned interface is a
    // counted reference, and `IFileOpenDialog` is `Release`-d on drop.
    let dialog: IFileOpenDialog =
        unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) }.map_err(com)?;
    // SAFETY: `dialog` is a valid interface; the options are only flags. Titles are
    // NUL-terminated UTF-16 that outlives the call, which copies it (`w!`, `HSTRING`).
    unsafe {
        let options = dialog.GetOptions().map_err(com)?;
        dialog
            .SetOptions(
                options
                    | if file.is_some() {
                        FOS_FILEMUSTEXIST
                    } else {
                        FOS_PICKFOLDERS
                    }
                    | FOS_FORCEFILESYSTEM
                    | FOS_PATHMUSTEXIST
                    | FOS_NOCHANGEDIR
                    | FOS_DONTADDTORECENT,
            )
            .map_err(com)?;
        match &file {
            Some(title) => dialog.SetTitle(title).map_err(com)?,
            None => dialog.SetTitle(w!("Select Folder")).map_err(com)?,
        }
    }
    let hwnd = owner.live().ok_or(PickError::OwnerGone)?;
    // SAFETY: `hwnd` is a window just verified in this process. `Show` runs the modal loop on this
    // thread and disables the owner until it closes.
    match unsafe { dialog.Show(Some(hwnd)) } {
        Ok(()) => {}
        Err(e) if e.code() == HRESULT::from_win32(ERROR_CANCELLED.0) => return Ok(None),
        Err(e) => return Err(com(e)),
    }
    // SAFETY: `Show` returned successfully; `GetResult` gives the selected item as a counted
    // reference.
    let item: IShellItem = unsafe { dialog.GetResult() }.map_err(com)?;
    // SAFETY: `item` is valid; the returned string is CoTaskMem memory and is immediately taken
    // over by `TaskString`.
    let name = TaskString(unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }.map_err(com)?);
    Ok(Some(PathBuf::from(name.to_os())))
}
