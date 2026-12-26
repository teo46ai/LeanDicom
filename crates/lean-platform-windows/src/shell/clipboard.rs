//! Clipboard: reads a single path and writes plain text for an explicit copy (`CF_UNICODETEXT`).

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::CF_UNICODETEXT;

use super::Owner;
use crate::path_text::{self, MAX_UNITS, PathTextError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipError {
    /// The clipboard is open in another application; this is not expected.
    Busy,
    /// No text on the clipboard.
    NoText,
    /// The owner window no longer exists.
    OwnerGone,
    /// Memory could not be allocated, or the clipboard did not accept the data.
    Refused,
    Text(PathTextError),
}

impl ClipError {
    pub fn message(self) -> &'static str {
        match self {
            Self::Busy => {
                "The clipboard is currently open in another application; try again \
                           shortly."
            }
            Self::NoText => "There is no text on the clipboard.",
            Self::OwnerGone => "Clipboard could not be read: main window not found.",
            Self::Refused => "The clipboard did not return text.",
            Self::Text(e) => e.message(),
        }
    }
}

/// Open clipboard; on drop, `CloseClipboard`. `!Send`: closed on the thread that opened it.
struct Open(std::marker::PhantomData<*const ()>);

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: Created only after a successful `OpenClipboard`, on the same thread, and dropped
        // once.
        let _ = unsafe { CloseClipboard() };
    }
}

/// Locked global memory; on drop, `GlobalUnlock`. The clipboard owns the memory; it is not freed.
struct Locked {
    handle: HGLOBAL,
    ptr: *const u16,
}

impl Drop for Locked {
    fn drop(&mut self) {
        // SAFETY: `handle` is the handle from the successful `GlobalLock` that created this object;
        // the lock count is decremented only here, once. An "error" returned when the count drops
        // to zero is the expected state.
        let _ = unsafe { GlobalUnlock(self.handle) };
    }
}

/// Reads a single folder path from the clipboard. The clipboard is not changed; the memory belongs
/// to the clipboard.
pub fn read_path_text(owner: Owner) -> Result<String, ClipError> {
    let hwnd = owner.live().ok_or(ClipError::OwnerGone)?;
    // SAFETY: `hwnd` is a window verified in this process. On success the clipboard is opened on
    // this thread; `Open` closes it with `CloseClipboard` on every exit. On failure (busy), it does
    // not wait.
    unsafe { OpenClipboard(Some(hwnd)) }.map_err(|_| ClipError::Busy)?;
    let _open = Open(std::marker::PhantomData);
    let format = u32::from(CF_UNICODETEXT.0);
    // SAFETY: The clipboard is open on this thread; the call takes only a format number.
    unsafe { IsClipboardFormatAvailable(format) }.map_err(|_| ClipError::NoText)?;
    // SAFETY: The clipboard is open. The returned handle belongs to the clipboard; it is valid
    // until `CloseClipboard` and is not freed.
    let handle: HANDLE = unsafe { GetClipboardData(format) }.map_err(|_| ClipError::NoText)?;
    let handle = HGLOBAL(handle.0);
    // SAFETY: `handle` is the HGLOBAL the clipboard gave for `CF_UNICODETEXT`; the content is not
    // read while the size is read.
    let bytes = unsafe { GlobalSize(handle) };
    if bytes < 2 {
        return Err(ClipError::Text(PathTextError::Malformed));
    }
    // The limit, before the content is read: at most MAX_UNITS units + NUL.
    // The allocated block may be larger than the limit (NUL may come early); even so, only the part
    // within the limit is read.
    let oversized = bytes / 2 > MAX_UNITS + 1;
    let units = (bytes / 2).min(MAX_UNITS + 1);
    // SAFETY: `handle` is a valid HGLOBAL; on success the returned pointer is valid for `bytes`
    // bytes while the lock is held. A null pointer counts as an error and no lock is created.
    let ptr = unsafe { GlobalLock(handle) } as *const u16;
    if ptr.is_null() {
        return Err(ClipError::Text(PathTextError::Malformed));
    }
    let locked = Locked { handle, ptr };
    if !(locked.ptr as usize).is_multiple_of(align_of::<u16>()) {
        return Err(ClipError::Text(PathTextError::Malformed));
    }
    // SAFETY: The pointer is non-null, u16-aligned, and `units * 2 <= bytes` bytes are valid while
    // the lock is held; another process cannot change the content while the clipboard is open. The
    // slice is read and copied only inside `clean`; `locked` and `_open` are dropped after that.
    let slice = unsafe { std::slice::from_raw_parts(locked.ptr, units) };
    if oversized && !slice.contains(&0) {
        return Err(ClipError::Text(PathTextError::TooLarge));
    }
    path_text::clean(slice).map_err(ClipError::Text)
}

/// Upper limit of the copied text (UTF-16 units, excluding the trailing NUL).
pub const MAX_COPY: usize = 256 * 1024;

/// Units going to the clipboard: line endings CRLF, one NUL at the end. Text is not truncated; text
/// that exceeds the limit or contains a NUL (which would be silently cut off on the clipboard) is
/// rejected.
fn copy_units(text: &str) -> Result<Vec<u16>, ClipError> {
    if text.contains('\0') {
        return Err(ClipError::Text(PathTextError::Malformed));
    }
    let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
    let mut units: Vec<u16> = text.encode_utf16().take(MAX_COPY + 1).collect();
    if units.len() > MAX_COPY {
        return Err(ClipError::Text(PathTextError::TooLarge));
    }
    units.push(0);
    Ok(units)
}

/// Global memory not yet handed to the clipboard; on drop it is freed once.
struct Block(HGLOBAL);

impl Drop for Block {
    fn drop(&mut self) {
        // SAFETY: The handle comes from a successful `GlobalAlloc`, is unlocked, and this object
        // owns it. When it is handed to the clipboard the object is `forget`-ed; this path then
        // never runs.
        let _ = unsafe { GlobalFree(Some(self.0)) };
    }
}

/// Puts the `units` content into movable global memory.
fn block_of(units: &[u16]) -> Result<Block, ClipError> {
    // SAFETY: Only the size and flags are given; on success the returned handle is owned by
    // `Block`.
    let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, size_of_val(units)) }
        .map_err(|_| ClipError::Refused)?;
    let block = Block(handle);
    // SAFETY: `handle` is the valid block just allocated; a null pointer counts as an error.
    let ptr = unsafe { GlobalLock(handle) } as *mut u16;
    if ptr.is_null() {
        return Err(ClipError::Refused);
    }
    let locked = Locked { handle, ptr };
    // SAFETY: The destination is at least `size_of_val(units)` bytes, the `GlobalAlloc` memory is
    // aligned for u16, and it does not overlap the source since it was just allocated; the lock is
    // held until the copy finishes.
    unsafe { std::ptr::copy_nonoverlapping(units.as_ptr(), ptr, units.len()) };
    drop(locked);
    Ok(block)
}

/// Writes the text to the system clipboard. Called only from the user's explicit copy action. If
/// the clipboard is busy, it does not wait and its content does not change.
pub fn write_text(owner: Owner, text: &str) -> Result<(), ClipError> {
    let hwnd = owner.live().ok_or(ClipError::OwnerGone)?;
    // Memory is prepared before the clipboard is opened: an error here does not erase the
    // clipboard's old content.
    let block = block_of(&copy_units(text)?)?;
    // SAFETY: `hwnd` is a window verified in this process. On success the clipboard is opened on
    // this thread; `Open` closes it with `CloseClipboard` on every exit.
    unsafe { OpenClipboard(Some(hwnd)) }.map_err(|_| ClipError::Busy)?;
    let _open = Open(std::marker::PhantomData);
    // SAFETY: The clipboard is open on this thread with a valid owner window.
    unsafe { EmptyClipboard() }.map_err(|_| ClipError::Refused)?;
    // SAFETY: The clipboard is open and ours; the handle is `GMEM_MOVEABLE`, unlocked, and is
    // UTF-16 text ending in NUL.
    // On success the system owns the memory (`forget`); on failure `Block` frees it once.
    unsafe { SetClipboardData(u32::from(CF_UNICODETEXT.0), Some(HANDLE(block.0.0))) }
        .map_err(|_| ClipError::Refused)?;
    std::mem::forget(block);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copied_text_is_whole_unicode_and_bounded() {
        let text = "ÇAĞRI ŞÜKRÜ İĞNE 1,25 mm\n1.2.840.113619.2.55.3.604688119.971.1700000000.123";
        let units = copy_units(text).unwrap();
        assert_eq!(units.last(), Some(&0));
        let back = String::from_utf16(&units[..units.len() - 1]).unwrap();
        assert_eq!(back, text.replace('\n', "\r\n"));
        assert_eq!(copy_units("a\r\nb").unwrap(), copy_units("a\nb").unwrap());
        assert_eq!(
            copy_units(&"x".repeat(MAX_COPY)).unwrap().len(),
            MAX_COPY + 1
        );
        assert_eq!(
            copy_units(&"x".repeat(MAX_COPY + 1)),
            Err(ClipError::Text(PathTextError::TooLarge))
        );
        assert!(copy_units("a\0b").is_err());
    }

    /// The memory block is filled and read without touching the clipboard, and freed once.
    #[test]
    fn the_block_holds_the_same_units() {
        let units = copy_units("Clip 2/2 · light").unwrap();
        for _ in 0..100 {
            let block = block_of(&units).unwrap();
            // SAFETY: The block is live and belongs to this test; the length read does not exceed
            // the allocated size.
            let same = unsafe {
                let ptr = GlobalLock(block.0) as *const u16;
                assert!(!ptr.is_null() && GlobalSize(block.0) >= size_of_val(&units[..]));
                let locked = Locked {
                    handle: block.0,
                    ptr,
                };
                std::slice::from_raw_parts(locked.ptr, units.len()) == &units[..]
            };
            assert!(same);
        }
    }

    #[test]
    fn a_missing_owner_never_touches_the_clipboard() {
        assert!(Owner::validate(0).is_none());
    }
}
