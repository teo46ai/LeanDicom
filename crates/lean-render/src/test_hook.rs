//! //! Test build only: a hook called when each block finishes in the application loops; it does
//! not depend on time.
use std::cell::RefCell;

thread_local! {
    static HOOK: RefCell<Option<Box<dyn FnMut()>>> = const { RefCell::new(None) };
}

pub(crate) fn block_done() {
    HOOK.with(|h| {
        if let Some(f) = h.borrow_mut().as_mut() {
            f();
        }
    });
}

pub(crate) fn set(f: Option<Box<dyn FnMut()>>) {
    HOOK.with(|h| *h.borrow_mut() = f);
}
