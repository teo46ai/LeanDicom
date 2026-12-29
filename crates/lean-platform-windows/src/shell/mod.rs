//! //! Windows Shell surface (`shell` feature): folder picker, path paste, and text copy.
//!
//! Safe Rust interface:
//! - [`Owner::validate`]: does not trust the integer the caller gives; checks that it is a live
//!   window in this process.
//! - [`pick_folder`]: opens an STA on the calling thread, shows a modal `IFileOpenDialog`, and
//!   closes it. To avoid blocking the UI thread, it must be called on a separate worker.
//! - [`read_path_text`]: reads only `CF_UNICODETEXT` from the clipboard; does not write, watch, or
//!   delete.
//! - [`write_text`]: writes a single `CF_UNICODETEXT` to the clipboard on the user's explicit copy
//!   action.
//!
//! COM objects are smart pointers from the `windows` crate (`Release` on drop); there is no
//! hand-written vtable.

mod clipboard;
mod folder;
mod owner;

pub use clipboard::{ClipError, read_path_text, write_text};
pub use folder::{PickError, pick_file, pick_folder};
pub use owner::Owner;
