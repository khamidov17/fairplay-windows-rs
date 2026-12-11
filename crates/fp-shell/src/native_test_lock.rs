//! One lock for every unit test that starts a real WebView2 browser. Each such test spawns several browser processes
//! (browser, GPU, renderer, utility); two of them at once starve each other's environment and controller creation on
//! CI runners. The lock covers the whole lib test binary, not one module, so tests under `prod` and `shell` exclude each other.

use std::sync::{Mutex, MutexGuard};

static NATIVE_BROWSER: Mutex<()> = Mutex::new(());

pub(crate) fn acquire() -> MutexGuard<'static, ()> {
    NATIVE_BROWSER.lock().unwrap_or_else(|e| e.into_inner())
}
