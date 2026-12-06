//! File picking, the allowed-site pane script and the site sign-in data rules (port of `FileAccess.cs`:
//! `FilePicker`, `SiteFrameScript`, `SiteData`).
//!
//! Students add their own files (open-book materials) in the normal, unlocked app, in a window of a few days
//! before the exam. Picking a file (the file dialog of an `<input type=file>`, a file dropped on the page) is
//! allowed only then: never during the pre-exam lock or the exam lock, and only for the exam server's own
//! page. The server and the page check size and type. Same rule as the Mac's and iPad's `FileAccess.swift`.

use crate::navigation;
use url::Url;

/// The page told a file was refused: the bridge action and the app's answer type.
pub const REFUSED_ACTION: &str = "fileRefused";
pub const REFUSED_TYPE: &str = "fileRefused";

/// May a file be picked now? `locked`: the pre-exam lock or the exam lock; `from_server`: asked by the exam
/// server's own page.
pub fn picker_allowed(locked: bool, from_server: bool) -> bool {
    !locked && from_server
}

/// The exam server's origin as the page sees it ("https://host", "http://host:8000"), only the characters an
/// origin has (it goes into a script).
pub fn origin(server: &Url) -> String {
    let host = crate::util::idn_host(server).to_lowercase();
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host
    };
    let port = match server.port() {
        Some(p) => format!(":{p}"),
        None => String::new(),
    };
    let o = format!("{}://{}{}", server.scheme().to_lowercase(), host, port);
    o.chars()
        .filter(|c| c.is_ascii_alphanumeric() || ":/.-[]".contains(*c))
        .collect()
}

/// The page guard for files, in every frame when a document is created. A file input click (also
/// `input.click()` and `showPicker()`) and a file dropped on the page are refused unless the app said files
/// are allowed (`window.__fairplayFiles(true)`, main frame of the exam server only, see `set_script`).
/// Refused by default: a page that loads during a lock never has a moment where files work. Frames of other
/// sites never pick or drop files. A refusal in the exam page asks the app to send `{type:"fileRefused"}`
/// (`post`: how the page posts).
pub fn guard_script(origin: &str, post: &str) -> String {
    format!(
        "(function () {{\n\
  var top = true;\n\
  try {{ top = window.top === window.self; }} catch (e) {{ top = false; }}\n\
  var server = location.origin === '{origin}';\n\
  var allowed = false;\n\
  if (top && server) {{\n\
    try {{\n\
      Object.defineProperty(window, '__fairplayFiles', {{ value: function (on) {{ allowed = on === true; }},\n\
        configurable: false, enumerable: false, writable: false }});\n\
    }} catch (e) {{}}\n\
  }}\n\
  function ok() {{ return allowed && top && server; }}\n\
  function tell() {{ if (top && server) {{ try {{ {post}({{ action: 'fileRefused' }}); }} catch (e) {{}} }} }}\n\
  function isFile(t) {{ return !!t && t.tagName === 'INPUT' && String(t.type).toLowerCase() === 'file'; }}\n\
  window.addEventListener('click', function (e) {{\n\
    if (isFile(e.target) && !ok()) {{ e.preventDefault(); e.stopImmediatePropagation(); tell(); }}\n\
  }}, true);\n\
  try {{\n\
    var click = HTMLInputElement.prototype.click;\n\
    HTMLInputElement.prototype.click = function () {{\n\
      if (isFile(this) && !ok()) {{ tell(); return; }}\n\
      return click.apply(this, arguments);\n\
    }};\n\
    var pick = HTMLInputElement.prototype.showPicker;\n\
    if (pick) HTMLInputElement.prototype.showPicker = function () {{\n\
      if (isFile(this) && !ok()) {{ tell(); throw new DOMException('Files cannot be added now', 'NotAllowedError'); }}\n\
      return pick.apply(this, arguments);\n\
    }};\n\
  }} catch (e) {{}}\n\
  function hasFiles(e) {{\n\
    var t = e.dataTransfer && e.dataTransfer.types;\n\
    if (!t) return false;\n\
    for (var i = 0; i < t.length; i++) if (t[i] === 'Files') return true;\n\
    return false;\n\
  }}\n\
  ['dragenter', 'dragover', 'drop'].forEach(function (k) {{\n\
    window.addEventListener(k, function (e) {{\n\
      if (!hasFiles(e) || ok()) return;\n\
      e.preventDefault(); e.stopImmediatePropagation();\n\
      try {{ e.dataTransfer.dropEffect = 'none'; }} catch (x) {{}}\n\
      if (k === 'drop') tell();\n\
    }}, true);\n\
  }});\n\
}})();"
    )
}

/// Turns files on or off in the exam page on screen (main frame). Harmless on a page without the guard.
pub fn set_script(allowed: bool) -> String {
    format!(
        "if (window.__fairplayFiles) {{ window.__fairplayFiles({}); }}",
        if allowed { "true" } else { "false" }
    )
}

/// Links in the allowed-site pane (an `<iframe>` of the exam page) that would open a new window or tab, or
/// replace the exam page, open in the pane instead: a click on a link or a form with target _blank / _new /
/// _top, and `window.open(url)`. Where they go is then checked like any frame navigation
/// (`navigation::allowed_frame_while_locked`): an allowed site opens, anything else is blocked. Only in
/// frames of other sites (https, not the exam server); the exam page itself keeps `window.open` returning
/// null and no window ever opens.
pub fn site_frame_script(origin: &str) -> String {
    format!(
        "(function () {{\n\
  var top = true;\n\
  try {{ top = window.top === window.self; }} catch (e) {{ top = false; }}\n\
  var site = !top && location.protocol === 'https:' && location.origin !== '{origin}';\n\
  window.open = function (u) {{\n\
    if (site && u !== undefined && u !== null && String(u) !== '') {{\n\
      try {{ location.assign(new URL(String(u), location.href).href); }} catch (e) {{}}\n\
    }}\n\
    return null;\n\
  }};\n\
  if (!site) return;\n\
  function here(el) {{\n\
    var t = String(el.getAttribute('target') || '').toLowerCase();\n\
    if (t === '_blank' || t === '_new' || t === '_top') el.setAttribute('target', '_self');\n\
  }}\n\
  document.addEventListener('click', function (e) {{\n\
    var a = e.target && e.target.closest ? e.target.closest('a[target], area[target]') : null;\n\
    if (a) here(a);\n\
  }}, true);\n\
  document.addEventListener('submit', function (e) {{\n\
    if (e.target && e.target.getAttribute) here(e.target);\n\
  }}, true);\n\
}})();"
    )
}

/// Sign-ins on allowed sites (e.g. Duke Box) live in the app's WebView2 profile, so a student who signs in
/// before the lock is still signed in during the exam. They are kept for the day and cleared when the student
/// signs out of FairPlay. Only the other sites' cookies are deleted: the exam server's data (its
/// localStorage keeps offline answers) is never touched.
pub mod site_data {
    use super::navigation;

    /// File (in the app's data folder) holding the day the other sites' cookies were last cleared.
    pub const DAY_FILE: &str = "site-data-day";

    pub fn is_login_path(path: &str) -> bool {
        navigation::is_login_path(path)
    }

    /// A student page shown only to a signed-in student (not the sign-in page).
    pub fn is_signed_in_path(path: &str) -> bool {
        let p = path.to_lowercase();
        (p == "/student" || p.starts_with("/student/")) && !is_login_path(path)
    }

    /// The sign-in page shown after a signed-in page, while unlocked: the student signed out (or the
    /// FairPlay sign-in ran out). Never while locked.
    pub fn is_sign_out(saw_signed_in_page: bool, path: &str, locked: bool) -> bool {
        saw_signed_in_page && !locked && is_login_path(path)
    }

    /// At launch: once per day, and never when the last run ended during a lock (that exam goes on and
    /// keeps its sign-ins).
    pub fn should_clear_at_launch(last_day: Option<&str>, today: &str, ended_locked: bool) -> bool {
        !ended_locked && last_day != Some(today)
    }

    /// A cookie of `domain` is kept: the exam server's host or a parent domain of it (".example.edu" for
    /// fairplay.example.edu).
    pub fn keeps(domain: Option<&str>, server_host: &str) -> bool {
        let d = domain.unwrap_or("").trim().to_lowercase();
        let d = d.strip_prefix('.').unwrap_or(&d);
        let s = server_host.to_lowercase();
        if d.is_empty() || s.is_empty() {
            return false;
        }
        s == d || s.ends_with(&format!(".{d}"))
    }

    /// `yyyy-MM-dd` of a local date.
    pub fn day(year: i32, month: u32, day: u32) -> String {
        format!("{year:04}-{month:02}-{day:02}")
    }
}
