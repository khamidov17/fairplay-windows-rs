//! The one browser-argument string of every WebView2 environment of the app (port of `WebViewArguments.cs`):
//! the main page, the native locked browser and the private sign-in profile. No page translation, and no
//! Chromium touchpad overscroll Back/Forward (a two-finger sideways swipe left the exam page).

pub const STANDARD: &str = "--disable-features=Translate,TouchpadOverscrollHistoryNavigation";
