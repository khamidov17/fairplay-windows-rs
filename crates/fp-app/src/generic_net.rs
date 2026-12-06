//! What a website exam (generic, plain or Canvas) says to the exam server while it runs: the locked
//! beat, the page heartbeat, the signed hand-in check, the one-time connect ticket and the events it
//! raises itself. Everything goes through `App::http` (the `ApiTransport` port); nothing here logs or
//! stores a ticket address.
//!
//! The beat, the hand-in check and the credentials of the exam live in a private `ManagedSession`
//! of this flow, bound when the exam opens and cleared when it ends. The server flow keeps its own for
//! the done page that follows (see the notes in `generic.rs`).
//!
//! Seams for the server flow (one body each, replace it when the server flow owns the outbox and the
//! page sender): [`App::external_post_event`] (a direct signed POST with a short retry; the durable
//! outbox belongs to the server flow) and the page sender `App::send_to_exam_page` (in `boxv.rs`).

use crate::app::App;
use crate::config::APP_VERSION;
use fp_core::crypto::signing;
use fp_core::http::{ApiRequest, Method};
use fp_core::managed_session::HandInResult;
use serde_json::{Value, json};
use std::time::Duration;
use url::Url;
use zeroize::Zeroizing;

pub(crate) type ThenFn = Box<dyn FnOnce(&mut App) + Send>;

/// A guard event is sent again at most this often for the same text, and at most this many per exam.
const EVENT_REPEAT: Duration = Duration::from_secs(10);
const MAX_EVENTS: usize = 200;
/// A failed event post is tried again this many times, this far apart.
const EVENT_RETRIES: u32 = 3;
const EVENT_RETRY_AFTER: Duration = Duration::from_secs(5);
const TICKET_FAILED: &str = "FairPlay could not get the exam ticket.";
const TICKET_MISMATCH: &str = "The ticket did not match the exam address.";

// ---------------------------------------------------------------- time

/// ISO 8601 text to Unix milliseconds. A text with no zone counts as UTC (the C# `AssumeUniversal`).
pub(crate) fn iso_to_ms(text: &str) -> Option<i64> {
    let text = text.trim();
    let (date, rest) = text.split_once(['T', ' '])?;
    let mut d = date.split('-');
    let year: i64 = d.next()?.parse().ok()?;
    let month: i64 = d.next()?.parse().ok()?;
    let day: i64 = d.next()?.parse().ok()?;
    if d.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let zone_at = rest.find(['Z', 'z', '+', '-']);
    let (clock, zone) = match zone_at {
        Some(i) => rest.split_at(i),
        None => (rest, ""),
    };
    let mut c = clock.split(':');
    let hour: i64 = c.next()?.parse().ok()?;
    let minute: i64 = c.next()?.parse().ok()?;
    let seconds = c.next().unwrap_or("0");
    if c.next().is_some() || hour > 23 || minute > 59 {
        return None;
    }
    let (whole, fraction) = seconds.split_once('.').unwrap_or((seconds, ""));
    let second: i64 = whole.parse().ok()?;
    if second > 60 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut millis: i64 = 0;
    for (i, b) in fraction.bytes().take(3).enumerate() {
        millis += i64::from(b - b'0') * [100, 10, 1][i];
    }
    let offset_minutes = match zone {
        "" | "Z" | "z" => 0,
        z => {
            let sign = if z.starts_with('-') { -1 } else { 1 };
            let body = &z[1..];
            let (h, m) = body.split_once(':').unwrap_or((body, "0"));
            let h: i64 = h.parse().ok()?;
            let m: i64 = m.parse().ok()?;
            if h > 23 || m > 59 {
                return None;
            }
            sign * (h * 60 + m)
        }
    };
    let days = days_from_civil(year, month, day);
    Some(
        (((days * 24 + hour) * 60 + minute - offset_minutes) * 60 + second) * 1000 + millis,
    )
}

/// Unix milliseconds to `2026-12-06T10:11:12.345Z`.
pub(crate) fn ms_to_iso(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let milli = ms.rem_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{milli:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

// ---------------------------------------------------------------- the ticket address

/// The address the server returned for the one-time ticket is loaded only when it has the exam address's
/// scheme, host, port and path, carries a non-empty `fp_ticket`, and has no user info and no fragment. The
/// rest of the query is the server's business.
pub(crate) fn ticket_ok(returned: &Url, exam: &Url) -> bool {
    if !matches!(returned.scheme(), "http" | "https")
        || returned.scheme() != exam.scheme()
        || returned.host_str().map(str::to_lowercase) != exam.host_str().map(str::to_lowercase)
        || returned.port_or_known_default() != exam.port_or_known_default()
        || returned.path() != exam.path()
        || !returned.username().is_empty()
        || returned.password().is_some()
        || returned.fragment().is_some()
    {
        return false;
    }
    returned
        .query()
        .is_some_and(|q| url::form_urlencoded::parse(q.as_bytes()).any(|(k, v)| k == "fp_ticket" && !v.is_empty()))
}

/// The server's own words for a failure (`message`, `detail` or `error`), at most 300 characters.
fn failure_text(body: &Value) -> Option<String> {
    ["message", "detail", "error"].iter().find_map(|key| {
        body.get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(300).collect())
    })
}

// ---------------------------------------------------------------- requests

impl App {
    pub(crate) fn ext_now_ms(&self) -> u64 {
        u64::try_from(self.now().as_millis()).unwrap_or(u64::MAX)
    }

    /// The server answered something: the exam server is reachable (any HTTP status counts).
    pub(crate) fn note_server_reached(&mut self) {
        let now = self.p.clock.wall_ms();
        self.generic.reach.note(now);
    }

    /// One API call of this flow; the answer is the status (`None`: no answer) and the JSON body.
    fn ext_http(
        &mut self,
        request: ApiRequest,
        then: impl FnOnce(&mut App, Option<u16>, Value) + Send + 'static,
    ) {
        self.http(request, move |app, result| match result {
            Ok(response) => {
                app.note_server_reached();
                then(app, Some(response.status), response.json().unwrap_or(Value::Null));
            }
            Err(_) => then(app, None, Value::Null),
        });
    }

    fn ext_request(&self, method: Method, endpoint: String, body: Option<Value>) -> Option<ApiRequest> {
        let exam = self.generic.exam.as_ref()?;
        let mut request = ApiRequest::new(method, endpoint, APP_VERSION);
        request.bearer = Zeroizing::new(exam.token.to_string());
        request.session.push_str(&exam.session);
        if let Some(body) = body {
            request.body = Zeroizing::new(serde_json::to_vec(&body).ok()?);
        }
        Some(request)
    }

    // ---- events ----

    /// A guard event of the website exam (a blocked address, a popup). The exam page never forwards events,
    /// so they go straight to the server under the exam's own attempt. The same text is not repeated within
    /// ten seconds.
    pub(crate) fn external_guard(&mut self, kind: &str, detail: &str) {
        let now = self.now();
        let key = format!("{kind}|{detail}");
        let state = &mut self.generic;
        if state.events.len() >= MAX_EVENTS && !state.events.contains_key(&key) {
            return;
        }
        if state
            .events
            .get(&key)
            .is_some_and(|last| now.saturating_sub(*last) < EVENT_REPEAT)
        {
            return;
        }
        state.events.insert(key, now);
        self.external_post_event(kind, detail);
    }

    /// Send one event to the server for the running exam, retried a few times when the network fails.
    pub(crate) fn external_post_event(&mut self, kind: &str, detail: &str) {
        self.log("guard", format!("{kind}: {detail}"));
        let Some(exam) = self.generic.exam.as_ref() else {
            return;
        };
        let attempt = exam.attempt.clone();
        let time = ms_to_iso(self.p.clock.server_ms());
        self.post_event_try(attempt, kind.to_owned(), detail.to_owned(), time, EVENT_RETRIES);
    }

    fn post_event_try(&mut self, attempt: String, kind: String, detail: String, time: String, left: u32) {
        let Some(exam) = self.generic.exam.as_ref().filter(|e| e.attempt == attempt) else {
            return;
        };
        let body = json!({"events": [{"type": kind, "detail": detail, "client_time": time}]});
        let endpoint = format!("api/student/attempts/{attempt}/events");
        let _ = exam;
        let Some(request) = self.ext_request(Method::Post, endpoint, Some(body)) else {
            return;
        };
        self.ext_http(request, move |app, status, _| {
            let retry = match status {
                Some(code) => code == 429 || code >= 500,
                None => true,
            };
            if retry && left > 0 {
                app.after(EVENT_RETRY_AFTER, move |app| {
                    app.post_event_try(attempt, kind, detail, time, left - 1)
                });
            }
        });
    }

    // ---- the locked beat ----

    /// One signed locked beat (`app-beat`), when one is due. `then` runs when it is answered, or at once
    /// when no beat was due.
    pub(crate) fn external_beat(&mut self, then: Option<ThenFn>) {
        let now = self.ext_now_ms();
        let server_ms = self.p.clock.server_ms();
        let locked = self.p.lock.is_locked();
        let checks = self.p.lock.check_summary();
        let began = self
            .generic
            .managed
            .as_mut()
            .map(|m| m.begin_beat(now, server_ms, locked, &checks));
        let Some(Ok(request)) = began else {
            if let Some(then) = then {
                then(self);
            }
            return;
        };
        let id = request.id;
        self.ext_http(request.request, move |app, status, body| {
            let now = app.ext_now_ms();
            let seen = app
                .generic
                .managed
                .as_mut()
                .and_then(|m| m.complete_beat(id, now, status, &body).ok());
            if let Some(seen) = seen
                && seen.should_check_hand_in
            {
                app.external_status_closed(seen.status.as_deref() == Some("session_gone"));
            }
            if let Some(then) = then {
                then(app);
            }
        });
    }

    // ---- the page heartbeat ----

    /// Every five seconds the page heartbeat picks up teacher-added time and a teacher close.
    pub(crate) fn external_heartbeat(&mut self) {
        let Some(exam) = self.generic.exam.as_ref() else {
            return;
        };
        if exam.finishing || exam.heartbeat_busy {
            return;
        }
        let attempt = exam.attempt.clone();
        let body = json!({"current_question": 0, "locked": self.p.lock.is_locked()});
        let endpoint = format!("api/student/attempts/{attempt}/heartbeat");
        let Some(request) = self.ext_request(Method::Post, endpoint, Some(body)) else {
            return;
        };
        if let Some(exam) = self.generic.exam.as_mut() {
            exam.heartbeat_busy = true;
        }
        self.ext_http(request, move |app, status, body| {
            let Some(exam) = app.generic.exam.as_mut().filter(|e| e.attempt == attempt) else {
                return;
            };
            exam.heartbeat_busy = false;
            if !status.is_some_and(|s| (200..300).contains(&s)) || exam.released {
                return;
            }
            if let Some(deadline) = body
                .get("deadline_at")
                .and_then(Value::as_str)
                .and_then(iso_to_ms)
            {
                exam.deadline_ms = Some(deadline);
                app.generic_deadline_moved_later();
            }
            if body.get("status").and_then(Value::as_str) == Some("submitted") {
                app.external_status_closed(false);
            }
        });
    }

    // ---- the signed hand-in ----

    /// Ask the server whether the signed hand-in is confirmed (`GET handin?nonce=..`, answered with a
    /// proof only the real server can make). `then(true)` only for a genuine confirmation. When a check is
    /// already running, this one is dropped: the running one reports.
    pub(crate) fn external_hand_in_check(&mut self, then: impl FnOnce(&mut App, bool) + Send + 'static) {
        let now = self.ext_now_ms();
        let began = self.generic.managed.as_mut().map(|m| m.begin_hand_in(now));
        let Some(Ok(request)) = began else {
            return;
        };
        let id = request.id;
        self.ext_http(request.request, move |app, status, body| {
            let now = app.ext_now_ms();
            let confirmed = matches!(
                app.generic
                    .managed
                    .as_mut()
                    .and_then(|m| m.complete_hand_in(id, now, status, &body).ok()),
                Some(HandInResult::Confirmed(_))
            );
            then(app, confirmed);
        });
    }

    // ---- the one-time ticket ----

    /// A connected exam: the APP asks for the one-time address, signed, after the lock and a fresh locked
    /// beat. The address is loaded exactly as given and is never logged or stored. Two tries, each with a
    /// new `ts` (a signed request is accepted once).
    pub(crate) fn external_open_with_ticket(&mut self, plain: Url) {
        self.external_beat(Some(Box::new(move |app| {
            app.ticket_try(plain, 2, TICKET_FAILED.to_owned())
        })));
    }

    fn ticket_try(&mut self, plain: Url, tries_left: u32, failure: String) {
        let Some(exam) = self.generic.exam.as_ref() else {
            return;
        };
        if exam.finishing || exam.released || self.generic.run.as_ref().is_none_or(|r| r.flow.leaving()) {
            return;
        }
        if tries_left == 0 {
            self.ticket_failed(&failure);
            return;
        }
        let attempt = exam.attempt.clone();
        let session = exam.session.to_string();
        let device = self.p.identity.device_id();
        let ts = self
            .p
            .clock
            .server_ms()
            .max(self.generic.last_ticket_ts + 1);
        self.generic.last_ticket_ts = ts;
        let message = format!("connect-ticket|{attempt}|{session}|{device}|{ts}");
        let signature = signing::sign(self.cfg.app_key(), &message);
        let body = json!({"session": session, "device_id": device, "ts": ts, "signature": signature});
        let endpoint = format!("api/student/attempts/{attempt}/connect-ticket");
        let Some(request) = self.ext_request(Method::Post, endpoint, Some(body)) else {
            return;
        };
        self.ext_http(request, move |app, status, body| {
            let Some(exam) = app
                .generic
                .exam
                .as_ref()
                .filter(|e| e.attempt == attempt && !e.finishing && !e.released)
            else {
                return;
            };
            if app.generic.run.as_ref().is_none_or(|r| r.flow.leaving()) {
                return;
            }
            let view = exam.view;
            let mut failure = failure_text(&body).unwrap_or_else(|| TICKET_FAILED.to_owned());
            if status == Some(200)
                && let Some(returned) = body
                    .get("url")
                    .and_then(Value::as_str)
                    .and_then(|u| Url::parse(u).ok())
            {
                if ticket_ok(&returned, &plain) {
                    app.view_command(
                        view,
                        crate::api::UiCommand::Navigate {
                            view,
                            url: returned.to_string(),
                        },
                    );
                    return;
                }
                failure = TICKET_MISMATCH.to_owned();
            }
            app.ticket_try(plain, tries_left - 1, failure);
        });
    }

    fn ticket_failed(&mut self, text: &str) {
        self.generic_notice(text, true);
        self.external_send(json!({"type": "externalFailed", "reason": "ticket", "message": text}));
    }

    /// An app-to-page message for the exam server's page (never for the website's page).
    pub(crate) fn external_send(&mut self, detail: Value) {
        self.send_to_exam_page(&detail);
    }
}
