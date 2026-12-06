use crate::api::{Event, UiCommand, ViewId, ViewKind};
use crate::app::App;
use crate::ports::Ports;
use fp_modes::file_access::site_data;
use std::time::Duration;

struct Cleanup {
    id: u64,
    view: ViewId,
    day: String,
    host: String,
    until: Duration,
}
pub(crate) struct CookieState {
    ended_locked: bool,
    launch_checked: bool,
    signed_in: bool,
    wanted: bool,
    sequence: u64,
    retry: Duration,
    pending: Option<Cleanup>,
    last_day: Option<String>,
}
impl CookieState {
    pub(crate) fn new(ports: &Ports) -> Self {
        let ended_locked = ["locked.marker", "prelock.marker", "native-lock.dat"]
            .iter()
            .any(|name| !matches!(ports.state.read(name), Ok(None)));
        let last_day = ports
            .state
            .read(site_data::DAY_FILE)
            .ok()
            .flatten()
            .filter(|v| v.len() <= 32)
            .and_then(|v| String::from_utf8(v).ok())
            .map(|v| v.trim().to_owned());
        Self {
            ended_locked,
            launch_checked: false,
            signed_in: false,
            wanted: false,
            sequence: 0,
            retry: Duration::ZERO,
            pending: None,
            last_day,
        }
    }
}
impl App {
    fn cookie_safe(&self, view: ViewId) -> bool {
        !self.terminal()
            && !self.lock_held()
            && !self.srv.session.exam_bound()
            && !self.p.lock.is_previewing()
            && !self.srv.marker_recovery_pending
            && self.srv.view == Some(view)
            && self
                .views
                .get(&view)
                .is_some_and(|v| v.kind == ViewKind::ServerPage && v.ready)
    }
    pub(crate) fn other_cookie_cleanup_allowed(
        &self,
        view: ViewId,
        request: u64,
        host: &str,
    ) -> bool {
        self.cookie_safe(view)
            && self.cookies.pending.as_ref().is_some_and(|p| {
                p.id == request && p.view == view && p.host == host && self.now() < p.until
            })
    }
    pub(crate) fn cookie_event(&mut self, event: &Event) {
        match event {
            Event::OtherCookiesCleared { view, request, ok } => {
                if !self
                    .cookies
                    .pending
                    .as_ref()
                    .is_some_and(|p| p.id == *request && p.view == *view)
                {
                    return;
                }
                let pending = self.cookies.pending.take().unwrap();
                if *ok {
                    self.cookies.wanted = false;
                    self.cookies.last_day = Some(pending.day.clone());
                    let state = self.p.state.clone();
                    self.spawn(
                        move || state.write(site_data::DAY_FILE, pending.day.as_bytes()),
                        |app, result| {
                            if result.is_err() {
                                app.log("files", "cookie cleanup day could not be saved");
                            }
                        },
                    );
                } else {
                    self.cookies.retry = self.now() + Duration::from_secs(30);
                }
            }
            Event::SourceChanged { view, url } => {
                if self.srv.view != Some(*view) {
                    return;
                }
                let Ok(url) = url::Url::parse(url) else {
                    return;
                };
                if url.origin() != self.cfg.server_url().origin() {
                    return;
                }
                if site_data::is_signed_in_path(url.path()) {
                    self.cookies.signed_in = true;
                } else if site_data::is_sign_out(
                    self.cookies.signed_in,
                    url.path(),
                    !self.cookie_safe(*view),
                ) {
                    self.cookies.signed_in = false;
                    self.cookies.wanted = true;
                    self.cookies.retry = Duration::ZERO;
                }
            }
            _ => {}
        }
        self.cookie_tick();
    }
    pub(crate) fn cookie_tick(&mut self) {
        if self.terminal() {
            return;
        }
        if self
            .cookies
            .pending
            .as_ref()
            .is_some_and(|p| self.now() >= p.until)
        {
            self.cookies.pending = None;
            self.cookies.retry = self.now() + Duration::from_secs(30);
        }
        let Some(view) = self.srv.view else {
            return;
        };
        if !self.views.get(&view).is_some_and(|v| v.ready) {
            return;
        }
        let Some(day) = self
            .p
            .system
            .local_day()
            .filter(|d| d.len() == 10 && d.bytes().all(|b| b.is_ascii_digit() || b == b'-'))
        else {
            return;
        };
        if !self.cookies.launch_checked {
            self.cookies.launch_checked = true;
            self.cookies.wanted |= site_data::should_clear_at_launch(
                self.cookies.last_day.as_deref(),
                &day,
                self.cookies.ended_locked,
            );
        }
        if !self.cookies.wanted
            || self.cookies.pending.is_some()
            || self.now() < self.cookies.retry
            || !self.cookie_safe(view)
        {
            return;
        }
        let Some(host) = self.cfg.server_url().host_str().map(str::to_owned) else {
            return;
        };
        let Some(id) = self.cookies.sequence.checked_add(1) else {
            return;
        };
        self.cookies.sequence = id;
        self.cookies.pending = Some(Cleanup {
            id,
            view,
            day,
            host: host.clone(),
            until: self.now() + Duration::from_secs(10),
        });
        self.emit(UiCommand::ClearOtherCookies {
            view,
            request: id,
            keep_host: host,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lockctl::LockOwner;
    use crate::testkit::{MemState, MemStores, Rig, SERVER};
    fn open(rig: &mut Rig) -> ViewId {
        let view = rig.app.server_view();
        rig.pump();
        rig.send(Event::ViewReady { view });
        view
    }
    fn request(rig: &mut Rig) -> (ViewId, u64, String) {
        rig.take()
            .into_iter()
            .find_map(|c| {
                if let UiCommand::ClearOtherCookies {
                    view,
                    request,
                    keep_host,
                } = c
                {
                    Some((view, request, keep_host))
                } else {
                    None
                }
            })
            .expect("cleanup requested")
    }
    #[test]
    fn new_day_cleanup_preserves_server_scope_and_records_only_success() {
        let mut rig = Rig::new();
        let view = open(&mut rig);
        let (v, id, host) = request(&mut rig);
        assert_eq!(v, view);
        assert_eq!(host, "exam.test");
        assert!(rig.app.other_cookie_cleanup_allowed(view, id, &host));
        assert!(
            !rig.app
                .other_cookie_cleanup_allowed(view, id, "foreign.test")
        );
        assert!(
            !rig.state
                .0
                .lock()
                .unwrap()
                .contains_key(site_data::DAY_FILE)
        );
        rig.send(Event::OtherCookiesCleared {
            view,
            request: id,
            ok: true,
        });
        assert_eq!(
            rig.state.0.lock().unwrap()[site_data::DAY_FILE],
            b"2026-12-06"
        );
        rig.send(Event::Tick);
        assert!(
            !rig.take()
                .iter()
                .any(|c| matches!(c, UiCommand::ClearOtherCookies { .. }))
        );
        let mut next = Rig::with(rig.state.clone(), rig.stores.clone());
        open(&mut next);
        assert!(
            !next
                .take()
                .iter()
                .any(|c| matches!(c, UiCommand::ClearOtherCookies { .. }))
        );
    }
    #[test]
    fn prior_lock_and_current_lock_preserve_site_signins() {
        let state = MemState::default();
        state
            .0
            .lock()
            .unwrap()
            .insert("locked.marker".into(), b"saved lock".to_vec());
        let mut rig = Rig::with(state, MemStores::default());
        open(&mut rig);
        assert!(
            !rig.take()
                .iter()
                .any(|c| matches!(c, UiCommand::ClearOtherCookies { .. }))
        );
        let mut rig = Rig::new();
        let view = open(&mut rig);
        let (_, id, host) = request(&mut rig);
        rig.app
            .begin_lock(LockOwner::PreLock, Default::default())
            .unwrap();
        assert!(!rig.app.other_cookie_cleanup_allowed(view, id, &host));
        rig.send(Event::OtherCookiesCleared {
            view,
            request: id,
            ok: false,
        });
        assert!(
            !rig.state
                .0
                .lock()
                .unwrap()
                .contains_key(site_data::DAY_FILE)
        );
    }
    #[test]
    fn signout_requires_observed_owned_student_route_and_rechecks_lock_at_effect() {
        let state = MemState::default();
        state
            .0
            .lock()
            .unwrap()
            .insert(site_data::DAY_FILE.into(), b"2026-12-06".to_vec());
        let mut rig = Rig::with(state, MemStores::default());
        let view = open(&mut rig);
        rig.take();
        rig.send(Event::SourceChanged {
            view,
            url: format!("{SERVER}/student/login"),
        });
        assert!(
            !rig.take()
                .iter()
                .any(|c| matches!(c, UiCommand::ClearOtherCookies { .. }))
        );
        rig.send(Event::SourceChanged {
            view,
            url: "https://foreign.test/student".into(),
        });
        rig.send(Event::SourceChanged {
            view,
            url: format!("{SERVER}/student/login"),
        });
        assert!(
            !rig.take()
                .iter()
                .any(|c| matches!(c, UiCommand::ClearOtherCookies { .. }))
        );
        rig.send(Event::SourceChanged {
            view,
            url: format!("{SERVER}/student"),
        });
        rig.send(Event::SourceChanged {
            view,
            url: format!("{SERVER}/student/login"),
        });
        let (_, id, host) = request(&mut rig);
        assert!(rig.app.other_cookie_cleanup_allowed(view, id, &host));
        rig.app.shutdown();
        assert!(!rig.app.other_cookie_cleanup_allowed(view, id, &host));
    }
    #[test]
    fn hung_enumeration_times_out_and_stale_completion_cannot_advance_day() {
        let mut rig = Rig::new();
        let view = open(&mut rig);
        let (_, id, host) = request(&mut rig);
        rig.clock.advance(Duration::from_secs(11));
        assert!(!rig.app.other_cookie_cleanup_allowed(view, id, &host));
        rig.app.cookie_tick();
        rig.send(Event::OtherCookiesCleared {
            view,
            request: id,
            ok: true,
        });
        assert!(
            !rig.state
                .0
                .lock()
                .unwrap()
                .contains_key(site_data::DAY_FILE)
        );
        rig.clock.advance(Duration::from_secs(30));
        rig.app.cookie_tick();
        rig.pump();
        let (_, next, _) = request(&mut rig);
        assert_ne!(next, id);
    }
}
