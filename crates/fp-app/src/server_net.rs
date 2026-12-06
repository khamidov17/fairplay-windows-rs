//! What the managed flow says to the exam server: signed beats, the offline key, the event outbox and the
//! answers sealed offline. See the notes in `server.rs`.

use crate::app::App;
use crate::ports::{NetFailure, Ports};
use crate::server::{iso, kinds};
use fp_core::crypto::sealed::{RETRY_SECONDS, SealInput, SealedAnswers};
use fp_core::http::{ApiRequest, ApiResponse, Method};
use fp_core::managed_session::RequestId;
use fp_core::outbox;
use fp_session::bridge::InMessage;
use fp_session::exam_binding::Exam;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::{Duration, SystemTime};

const SEALED_FILE: &str = "sealed.json";
const UPLOAD_EVERY: Duration = Duration::from_secs(60);
const OUTBOX_REFRESH_EVERY: Duration = Duration::from_secs(5);

fn event_text(value: &str, limit: usize) -> String {
    let mut end = value.len().min(limit);
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_owned()
}

/// An answer sheet sealed offline, kept until the server accepts it. Written to `sealed.json`.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(crate) struct SealedRecord {
    attempt_id: String,
    token: String,
    session: String,
    device_id: String,
    client_seq: i64,
    sealed_at: String,
    clock: String,
    answers_json: String,
    payload: String,
    proof: String,
    #[serde(default)]
    saved_ms: i64,
}

pub(crate) fn load_sealed(ports: &Ports) -> std::io::Result<Vec<SealedRecord>> {
    match ports.state.read(SEALED_FILE)? {
        Some(bytes) => serde_json::from_slice(&bytes).map_err(std::io::Error::other),
        None => Ok(Vec::new()),
    }
}

/// Status, JSON body and `Retry-After` of an answer (no answer: no status and no body).
pub(crate) fn split(result: Result<ApiResponse, NetFailure>) -> (Option<u16>, Value, Option<u32>) {
    match result {
        Ok(response) => {
            let retry = response.retry_after_seconds(SystemTime::now());
            (
                Some(response.status),
                response.json().unwrap_or(Value::Null),
                retry,
            )
        }
        Err(_) => (None, Value::Null, None),
    }
}

impl App {
    /// One API call that remembers whether the server's clock was heard (seals say so).
    pub(crate) fn srv_http(
        &mut self,
        request: ApiRequest,
        then: impl FnOnce(&mut App, Result<ApiResponse, NetFailure>) + Send + 'static,
    ) {
        self.http(request, move |app, result| {
            if result
                .as_ref()
                .is_ok_and(|response| response.date.is_some())
            {
                app.srv.clock_seen = true;
            }
            then(app, result)
        });
    }

    // ---- the tick ----

    pub(crate) fn server_net_tick(&mut self) {
        let now = self.srv_ms();
        if let Some(managed) = self.srv.managed.as_mut() {
            managed.expire(now);
        }
        if self.srv.session.is_locked()
            && !self.srv.session.is_pre_locked()
            && self.lock_owner() == Some(crate::lockctl::LockOwner::Managed)
        {
            self.server_beat();
            self.server_offline_key();
        }
        self.server_retry_tick();
        self.server_flush_outbox();
        if self.now() >= self.srv.upload_next {
            self.srv.upload_next = self.now() + UPLOAD_EVERY;
            self.server_upload_sealed();
        }
    }

    // ---- beats ----

    /// One signed beat when one is due (every 5 s while locked).
    pub(crate) fn server_beat(&mut self) {
        self.server_request_beat(false);
    }

    pub(crate) fn server_beat_now(&mut self) {
        self.server_request_beat(true);
    }

    fn server_request_beat(&mut self, immediate: bool) {
        let now = self.srv_ms();
        let server_ms = self.p.clock.server_ms();
        let real_locked = self.p.lock.is_locked();
        let checks = self.p.lock.check_summary();
        let begun = self.srv.managed.as_mut().and_then(|managed| {
            if immediate {
                managed
                    .begin_beat_now(now, server_ms, real_locked, &checks)
                    .ok()
            } else {
                managed
                    .begin_beat(now, server_ms, real_locked, &checks)
                    .ok()
            }
        });
        let Some(request) = begun else {
            return;
        };
        let id = request.id;
        self.srv.beat_pending = Some(id);
        self.srv_http(request.request, move |app, result| {
            app.server_beat_done(id, result)
        });
    }

    /// The beat that tells the teacher the lock is over. Sent before the exam is forgotten.
    pub(crate) fn server_last_beat(&mut self) {
        let now = self.srv_ms();
        let server_ms = self.p.clock.server_ms();
        let checks = self.p.lock.check_summary();
        let begun = self.srv.managed.as_mut().and_then(|managed| {
            managed.end_lock();
            managed.begin_beat(now, server_ms, false, &checks).ok()
        });
        if let Some(request) = begun {
            self.srv_http(request.request, |_, _| {});
        }
    }

    fn server_beat_done(&mut self, id: RequestId, result: Result<ApiResponse, NetFailure>) {
        if self.srv.beat_pending != Some(id) {
            return;
        }
        self.srv.beat_pending = None;
        let (status, body, _) = split(result);
        let now = self.srv_ms();
        let Some(managed) = self.srv.managed.as_mut() else {
            return;
        };
        let Ok(seen) = managed.complete_beat(id, now, status, &body) else {
            return;
        };
        if let Some(state) = seen.approval
            && self.srv.last_approval.as_deref() != Some(state.as_str())
        {
            self.log("approval", state.clone());
            self.srv.last_approval = Some(state.clone());
            self.server_send(json!({"type": "approval", "state": state}));
        }
        if seen.should_check_hand_in
            && let Some(status) = seen.status
        {
            self.server_beat_status(&status);
        }
        self.external_ticket_beat_ready();
    }

    // ---- the offline exit key ----

    fn server_offline_key(&mut self) {
        let now = self.srv_ms();
        let server_ms = self.p.clock.server_ms();
        let begun = self
            .srv
            .managed
            .as_mut()
            .and_then(|managed| managed.begin_offline_key(now, server_ms).ok());
        let Some(request) = begun else {
            return;
        };
        let id = request.id;
        self.srv_http(request.request, move |app, result| {
            let (status, body, _) = split(result);
            let now = app.srv_ms();
            if let Some(managed) = app.srv.managed.as_mut() {
                match managed.complete_offline_key(id, now, status, &body) {
                    Ok(true) => app.log("exit", "the offline exit key arrived"),
                    Ok(false) => {}
                    Err(_) => app.log("exit", "an offline key answer was stale"),
                }
            }
            app.server_refresh_key();
        });
    }

    /// The offline exit verifies against a copy of the exam key `ManagedSession` holds.
    pub(crate) fn server_refresh_key(&mut self) {
        let key = self
            .srv
            .managed
            .as_ref()
            .and_then(|managed| managed.offline_key().map(|key| key.to_vec()));
        if let Ok(mut cell) = self.srv.offline_key.lock() {
            *cell = key;
        }
    }

    // ---- the event outbox ----

    /// An event of the exam, queued for its own attempt (never another one).
    pub(crate) fn server_post_event(&mut self, exam: &Exam, kind: &str, detail: &str, time: &str) {
        self.server_enqueue(
            exam.attempt_id.clone(),
            exam.token.clone(),
            Some(exam.session.clone()),
            kind,
            detail,
            time,
        );
    }

    pub(crate) fn server_enqueue(
        &mut self,
        attempt_id: String,
        token: String,
        session: Option<String>,
        kind: &str,
        detail: &str,
        time: &str,
    ) {
        let now = self.p.clock.wall_ms();
        let event = outbox::Event {
            attempt_id,
            token,
            session,
            kind: kind.to_owned(),
            detail: event_text(detail, 2000),
            client_time: event_text(time, 60),
        };
        if self.srv.outbox.is_none() {
            self.srv.outbox = self
                .p
                .stores
                .outbox()
                .ok()
                .and_then(|store| outbox::Outbox::open(crate::ports::BoxedOutbox(store)).ok());
        }
        let Some(outbox) = self.srv.outbox.as_mut() else {
            self.log("events", format!("{kind}: the outbox is not available"));
            return;
        };
        let queued = (|| {
            match outbox.refresh() {
                Err(outbox::Error::Conflict) => outbox.reload()?,
                result => result?,
            }
            for retry in 0..3 {
                match outbox.enqueue(event.clone(), now) {
                    Err(outbox::Error::Conflict) if retry < 2 => match outbox.refresh() {
                        Err(outbox::Error::Conflict) => outbox.reload()?,
                        result => result?,
                    },
                    result => return result,
                }
            }
            Err(outbox::Error::Conflict)
        })();
        if let Err(error) = queued {
            self.log("events", format!("{kind}: not queued ({error:?})"));
            return;
        }
        self.server_flush_outbox();
    }

    pub(crate) fn server_record_recovered_marker(
        &mut self,
        digest: [u8; 32],
        event: outbox::Event,
    ) -> bool {
        if self.srv.outbox_busy {
            return false;
        }
        if self.srv.outbox.is_none() {
            self.srv.outbox = self
                .p
                .stores
                .outbox()
                .ok()
                .and_then(|store| outbox::Outbox::open(crate::ports::BoxedOutbox(store)).ok());
        }
        let Some(outbox) = self.srv.outbox.as_mut() else {
            self.log(
                "events",
                "the recovered marker is retained because the outbox is unavailable",
            );
            return false;
        };
        if let Err(error) = outbox
            .reload()
            .and_then(|()| outbox.record_recovered_marker(digest, event, self.p.clock.wall_ms()))
        {
            self.log(
                "events",
                format!("the recovered marker is retained: {error:?}"),
            );
            self.server_flush_outbox();
            return false;
        }
        self.server_flush_outbox();
        true
    }

    /// Send what is due (one batch at a time; a 401 is retried at once with the attempt's current token).
    pub(crate) fn server_flush_outbox(&mut self) {
        if self.srv.outbox_busy {
            return;
        }
        let now = self.p.clock.wall_ms();
        let refresh = self.now() >= self.srv.outbox_refresh_next;
        if refresh {
            self.srv.outbox_refresh_next = self.now() + OUTBOX_REFRESH_EVERY;
            if self.srv.outbox.is_none() {
                self.srv.outbox =
                    self.p.stores.outbox().ok().and_then(|store| {
                        outbox::Outbox::open(crate::ports::BoxedOutbox(store)).ok()
                    });
            }
        }
        let Some(outbox) = self.srv.outbox.as_mut() else {
            return;
        };
        if (refresh || outbox.pending() > 0) && outbox.refresh().is_err() {
            return;
        }
        if outbox.pending() == 0 {
            return;
        }
        let request = match outbox.next_request(now) {
            Ok(Some(request)) => request,
            Ok(None) => return,
            Err(outbox::Error::ReloadRequired) => {
                let _ = outbox.reload();
                return;
            }
            Err(_) => return,
        };
        let mut wire = ApiRequest::new(
            Method::Post,
            format!("api/student/attempts/{}/events", request.attempt_id()),
            crate::config::APP_VERSION,
        );
        wire.bearer = zeroize::Zeroizing::new(request.token().to_owned());
        if let Some(session) = request.session() {
            wire.session = zeroize::Zeroizing::new(session.to_owned());
        }
        wire.body = request.body();
        self.srv.outbox_busy = true;
        self.srv_http(wire, move |app, result| {
            app.srv.outbox_busy = false;
            let (status, _, retry_after) = split(result);
            let now = app.p.clock.wall_ms();
            let fresh = app.server_current_token(request.attempt_id());
            let outcome = app.srv.outbox.as_mut().map(|outbox| {
                outbox.complete(request, status, retry_after, now, |_| fresh.clone())
            });
            match outcome {
                Some(Ok(done)) => {
                    if done.discarded > 0 {
                        app.log(
                            "events",
                            format!("{} event(s) were refused for good", done.discarded),
                        );
                    }
                    if done.retry_at.is_none() {
                        app.server_flush_outbox();
                    }
                }
                Some(Err(error)) => {
                    app.log("events", format!("outbox: {error:?}"));
                    if let Some(outbox) = app.srv.outbox.as_mut() {
                        let _ = outbox.reload();
                    }
                }
                None => {}
            }
        });
    }

    /// The token the page gave the app for this attempt (the one a refused event is sent again with).
    fn server_current_token(&self, attempt: &str) -> Option<String> {
        self.srv
            .session
            .binding
            .current()
            .filter(|exam| exam.attempt_id == attempt)
            .map(|exam| exam.token.clone())
    }

    // ---- sealed answers ----

    /// The page's "seal": the answers are sealed with the exam key and kept for the upload.
    pub(crate) fn server_seal(&mut self, message: &InMessage) {
        let reply = |app: &mut App, body: Value| app.server_send(body);
        let attempt = message.attempt_id.clone().unwrap_or_default();
        let exam = self.srv.session.binding.current().cloned();
        let key = self
            .srv
            .managed
            .as_ref()
            .and_then(|managed| managed.offline_key().copied());
        let failed = |reason: &str| json!({"type": "sealed", "attempt_id": attempt, "ok": false, "reason": reason});
        if !self.srv.sealed_available {
            return reply(self, failed("write_failed"));
        }
        let Some(exam) = exam else {
            return reply(self, failed("no_session"));
        };
        if message.attempt_id.as_deref() != Some(exam.attempt_id.as_str()) {
            return reply(self, failed("wrong_attempt"));
        }
        let (Some(answers), Some(seq)) = (message.answers_json.as_deref(), message.client_seq)
        else {
            return reply(self, failed("bad_request"));
        };
        let Some(key) = key else {
            return reply(self, failed("no_key"));
        };
        let server_ms = self.p.clock.server_ms();
        let sealed_at =
            time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(server_ms) * 1_000_000)
                .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
        let device = self.p.identity.device_id();
        let created = SealedAnswers::create(
            SealInput {
                attempt: &exam.attempt_id,
                token: &exam.token,
                session: &exam.session,
                device: &device,
                client_seq: seq,
                answers_json: answers,
                sealed_at,
                clock_from_server: self.srv.clock_seen,
            },
            &key,
        );
        let Ok(sealed) = created else {
            self.log("seal", "seal failed: invalid");
            return reply(self, failed("invalid"));
        };
        let Ok(Value::Object(mut fields)) = serde_json::to_value(&sealed) else {
            return reply(self, failed("invalid"));
        };
        fields.insert("SavedMs".into(), json!(self.p.clock.wall_ms()));
        let Ok(record) = serde_json::from_value::<SealedRecord>(Value::Object(fields)) else {
            return reply(self, failed("invalid"));
        };
        // A newer seal of the attempt is kept: an older one is refused as stale.
        if self
            .srv
            .sealed
            .iter()
            .any(|old| old.attempt_id == record.attempt_id && old.client_seq > record.client_seq)
        {
            self.log("seal", "seal failed: stale (a newer seal exists)");
            return reply(self, failed("stale"));
        }
        let (sealed_at_text, clock) = (record.sealed_at.clone(), record.clock.clone());
        let previous = self.srv.sealed.clone();
        self.srv
            .sealed
            .retain(|old| old.attempt_id != record.attempt_id);
        self.srv.sealed.push(record);
        if self.server_save_sealed().is_err() {
            self.srv.sealed = previous;
            self.log("seal", "seal failed: write_failed");
            return reply(self, failed("write_failed"));
        }
        self.log(
            "seal",
            format!(
                "sealed attempt={} seq={seq} at={sealed_at_text} clock={clock}",
                exam.attempt_id
            ),
        );
        self.server_guard(kinds::ANSWERS_SEALED, &format!("seq={seq} clock={clock}"));
        reply(
            self,
            json!({"type": "sealed", "attempt_id": exam.attempt_id, "ok": true,
                   "sealed_at": sealed_at_text, "clock": clock}),
        );
        self.srv.upload_next = Duration::ZERO;
        self.server_upload_sealed();
    }

    fn server_save_sealed(&mut self) -> std::io::Result<()> {
        if !self.srv.sealed_available {
            return Err(std::io::Error::other(
                "sealed answer storage is unavailable",
            ));
        }
        if self.srv.sealed.is_empty() {
            self.p.state.remove(SEALED_FILE)?;
            return if self.p.state.read(SEALED_FILE)?.is_none() {
                Ok(())
            } else {
                Err(std::io::Error::other(
                    "sealed answer removal was not durable",
                ))
            };
        }
        let bytes = serde_json::to_vec(&self.srv.sealed).map_err(std::io::Error::other)?;
        self.p.state.write(SEALED_FILE, &bytes)?;
        if self.p.state.read(SEALED_FILE)?.as_deref() == Some(bytes.as_slice()) {
            Ok(())
        } else {
            Err(std::io::Error::other("sealed answer write was not durable"))
        }
    }

    /// Upload the sealed sheets, one at a time. A sheet is deleted only after the server accepted it (200).
    pub(crate) fn server_upload_sealed(&mut self) {
        if self.srv.upload_busy || self.srv.sealed.is_empty() || !self.srv.sealed_available {
            return;
        }
        self.srv.upload_busy = true;
        self.server_upload_next(0);
    }

    fn server_upload_next(&mut self, index: usize) {
        let Some(record) = self.srv.sealed.get(index).cloned() else {
            self.srv.upload_busy = false;
            return;
        };
        let mut wire = ApiRequest::new(
            Method::Post,
            format!("api/student/attempts/{}/sealed-submit", record.attempt_id),
            crate::config::APP_VERSION,
        );
        wire.bearer = zeroize::Zeroizing::new(record.token.clone());
        wire.session = zeroize::Zeroizing::new(record.session.clone());
        wire.body = zeroize::Zeroizing::new(
            serde_json::to_vec(&json!({
                "payload": record.payload, "proof": record.proof, "answers_json": record.answers_json,
                "client_seq": record.client_seq, "sealed_at": record.sealed_at,
            }))
            .unwrap_or_default(),
        );
        self.srv_http(wire, move |app, result| {
            let status = result.ok().map(|response| response.status);
            app.log(
                "seal",
                format!(
                    "upload attempt={} -> {}",
                    record.attempt_id,
                    status.map_or("unreachable".to_owned(), |s| s.to_string())
                ),
            );
            let mut next = index + 1;
            if status == Some(200) {
                let previous = app.srv.sealed.clone();
                // Only the copy that was uploaded: a newer seal may have replaced it meanwhile.
                let before = app.srv.sealed.len();
                app.srv.sealed.retain(|now| {
                    !(now.attempt_id == record.attempt_id
                        && now.client_seq == record.client_seq
                        && now.proof == record.proof)
                });
                if app.srv.sealed.len() < before {
                    next = index;
                }
                if app.server_save_sealed().is_err() {
                    app.srv.sealed = previous;
                    app.srv.upload_busy = false;
                    app.log(
                        "seal",
                        "accepted upload retained because durable removal failed",
                    );
                    return;
                }
                let time = iso(app.p.clock.server_ms());
                app.server_enqueue(
                    record.attempt_id.clone(),
                    record.token.clone(),
                    Some(record.session.clone()),
                    kinds::SEALED_UPLOADED,
                    &format!("seq={}", record.client_seq),
                    &time,
                );
            } else {
                let age_ms = app.p.clock.wall_ms().saturating_sub(record.saved_ms);
                if age_ms > RETRY_SECONDS * 1000 {
                    let previous = app.srv.sealed.clone();
                    app.srv.sealed.retain(|now| now.proof != record.proof);
                    if app.server_save_sealed().is_err() {
                        app.srv.sealed = previous;
                        app.srv.upload_busy = false;
                        app.log(
                            "seal",
                            "expired upload retained because durable removal failed",
                        );
                        return;
                    }
                    next = index;
                }
            }
            app.server_upload_next(next);
        });
    }
}
