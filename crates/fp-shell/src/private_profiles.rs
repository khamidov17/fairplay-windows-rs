use fp_windows::state_files::StateFiles;
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::io;
use std::path::PathBuf;
use std::rc::Rc;
#[cfg(test)]
use std::time::Duration;
use std::time::Instant;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{ClearBrowsingDataCompletedHandler, ProfileDeletedEventHandler, take_pwstr};
use windows::core::{Interface, PWSTR};

const FILE: &str = "private-profiles.json";
const CURSOR_FILE: &str = "private-profiles-sweep.json";
const MAX_CURSOR_BYTES: usize = 128;
const MAX_BYTES: usize = 128 * 1024;
const MAX_NAMES: usize = 1024;

type Completion = Box<dyn FnOnce(bool)>;
type CloseController = Box<dyn FnOnce() -> windows::core::Result<()>>;

pub fn owned_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("fpv") else {
        return false;
    };
    let Some((view, rest)) = rest.split_once('-') else {
        return false;
    };
    if view.is_empty()
        || view.parse::<u32>().is_err()
        || !view.bytes().all(|c| c.is_ascii_digit())
        || rest.len() < 38
    {
        return false;
    }
    let Some((guid, pane)) = rest.get(..36).zip(rest.get(36..)) else {
        return false;
    };
    let Some(pane) = pane.strip_prefix('-') else {
        return false;
    };
    pane.parse::<u32>().is_ok()
        && !pane.is_empty()
        && pane.bytes().all(|c| c.is_ascii_digit())
        && guid.bytes().enumerate().all(|(index, c)| {
            if [8, 13, 18, 23].contains(&index) {
                c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}

pub struct Ledger {
    files: StateFiles,
    names: RefCell<BTreeSet<String>>,
}

impl Ledger {
    pub fn open(root: PathBuf) -> io::Result<Rc<Self>> {
        let files = StateFiles::new(root);
        let names = match files.read_identified(FILE, MAX_BYTES)? {
            None => BTreeSet::new(),
            Some((bytes, _)) => {
                let entries: Vec<String> =
                    serde_json::from_slice(&bytes).map_err(io::Error::other)?;
                if entries.len() > MAX_NAMES || entries.iter().any(|name| !owned_name(name)) {
                    return Err(io::Error::other("invalid private profile ledger"));
                }
                let names: BTreeSet<_> = entries.iter().cloned().collect();
                let folded: BTreeSet<_> = entries
                    .iter()
                    .map(|name| name.to_ascii_lowercase())
                    .collect();
                if folded.len() != entries.len() {
                    return Err(io::Error::other("duplicate private profile ledger entry"));
                }
                names
            }
        };
        Ok(Rc::new(Self {
            files,
            names: RefCell::new(names),
        }))
    }

    pub fn names(&self) -> Vec<String> {
        self.names.borrow().iter().cloned().collect()
    }

    pub fn sweep_batch(&self) -> io::Result<Vec<String>> {
        let cursor = self
            .files
            .read_identified(CURSOR_FILE, MAX_CURSOR_BYTES)?
            .map(|(bytes, _)| {
                let name: String = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
                if !owned_name(&name) {
                    return Err(io::Error::other("invalid private profile sweep cursor"));
                }
                Ok(name)
            })
            .transpose()?;
        let selected = crate::profile_cleanup::sweep_batch(&self.names(), cursor.as_deref());
        if let Some(last) = selected.last() {
            let bytes = serde_json::to_vec(last).map_err(io::Error::other)?;
            if bytes.len() > MAX_CURSOR_BYTES {
                return Err(io::Error::other(
                    "private profile sweep cursor is too large",
                ));
            }
            self.files.write(CURSOR_FILE, &bytes)?;
        }
        Ok(selected)
    }

    pub fn add(&self, name: &str) -> io::Result<()> {
        if !owned_name(name) {
            return Err(io::Error::other("private profile name is not owned"));
        }
        let mut next = self.names.borrow().clone();
        if next.iter().any(|entry| entry.eq_ignore_ascii_case(name)) {
            return Ok(());
        }
        next.insert(name.to_owned());
        if next.len() > MAX_NAMES {
            return Err(io::Error::other("private profile ledger is full"));
        }
        self.write(next)
    }

    fn retire(&self, name: &str) -> io::Result<()> {
        let mut next = self.names.borrow().clone();
        next.remove(name);
        self.write(next)
    }

    fn write(&self, next: BTreeSet<String>) -> io::Result<()> {
        let bytes = serde_json::to_vec(&next).map_err(io::Error::other)?;
        if bytes.len() > MAX_BYTES {
            return Err(io::Error::other("private profile ledger is too large"));
        }
        self.files.write(FILE, &bytes)?;
        *self.names.borrow_mut() = next;
        Ok(())
    }
}

pub struct Deletion {
    profile: RefCell<Option<ICoreWebView2Profile8>>,
    token: Cell<i64>,
    name: String,
    ledger: Rc<Ledger>,
    completion: RefCell<Option<Completion>>,
    result: Cell<Option<bool>>,
    delete_requested: Cell<bool>,
    delete_accepted: Cell<bool>,
    clear_only: bool,
    clear_accepted: Cell<bool>,
    clear_acknowledged: Cell<Option<bool>>,
    close_controller: RefCell<Option<CloseController>>,
    close_confirmed: Cell<bool>,
    deletion_acknowledged: Cell<bool>,
    deadline: Instant,
    started: Instant,
}

impl Deletion {
    pub fn start(
        profile: ICoreWebView2Profile,
        ledger: Rc<Ledger>,
        done: Completion,
        deadline: Instant,
        close_controller: CloseController,
    ) -> Rc<Self> {
        Self::start_operation(profile, ledger, done, deadline, close_controller, false)
    }

    pub fn start_clear(
        profile: ICoreWebView2Profile,
        ledger: Rc<Ledger>,
        done: Completion,
        deadline: Instant,
        close_controller: CloseController,
    ) -> Rc<Self> {
        Self::start_operation(profile, ledger, done, deadline, close_controller, true)
    }

    fn start_operation(
        profile: ICoreWebView2Profile,
        ledger: Rc<Ledger>,
        done: Completion,
        deadline: Instant,
        close_controller: CloseController,
        clear_only: bool,
    ) -> Rc<Self> {
        let mut name = PWSTR::null();
        let name = unsafe { profile.ProfileName(&mut name) }
            .inspect_err(|error| {
                crate::diagnostics::write(
                    "webview",
                    &format!(
                        "private profile identity query failed: HRESULT 0x{:08x}",
                        error.code().0 as u32
                    ),
                );
            })
            .ok()
            .map(|()| take_pwstr(name))
            .unwrap_or_default();
        let name = ledger
            .names
            .borrow()
            .iter()
            .find(|entry| entry.eq_ignore_ascii_case(&name))
            .cloned()
            .unwrap_or(name);
        let profile = profile
            .cast::<ICoreWebView2Profile8>()
            .inspect_err(|error| {
                crate::diagnostics::write(
                    "webview",
                    &format!(
                        "private profile deletion interface unavailable: HRESULT 0x{:08x}",
                        error.code().0 as u32
                    ),
                );
            })
            .ok();
        let deletion = Rc::new(Self {
            profile: RefCell::new(profile),
            token: Cell::new(0),
            name,
            ledger,
            completion: RefCell::new(Some(done)),
            result: Cell::new(None),
            delete_requested: Cell::new(false),
            delete_accepted: Cell::new(false),
            clear_only,
            clear_accepted: Cell::new(false),
            clear_acknowledged: Cell::new(None),
            close_controller: RefCell::new(Some(close_controller)),
            close_confirmed: Cell::new(false),
            deletion_acknowledged: Cell::new(false),
            deadline,
            started: Instant::now(),
        });
        if deletion.poll() {
            return deletion;
        }
        let profile = deletion.profile.borrow().clone();
        let Some(profile) = profile.filter(|_| {
            owned_name(&deletion.name) && deletion.ledger.names.borrow().contains(&deletion.name)
        }) else {
            crate::diagnostics::write(
                "webview",
                "private profile deletion refused: profile interface or owned ledger identity unavailable",
            );
            deletion.finish(false);
            return deletion;
        };
        let weak = Rc::downgrade(&deletion);
        let mut token = 0;
        let subscribed = if clear_only {
            Ok(())
        } else {
            unsafe {
                profile.add_Deleted(
                    &ProfileDeletedEventHandler::create(Box::new(move |_, _| {
                        if let Some(deletion) = weak.upgrade() {
                            deletion.acknowledge();
                        }
                        Ok(())
                    })),
                    &mut token,
                )
            }
        };
        if let Err(error) = subscribed {
            crate::diagnostics::write(
                "webview",
                &format!(
                    "private profile Deleted subscription failed: HRESULT 0x{:08x}",
                    error.code().0 as u32
                ),
            );
            deletion.finish(false);
            return deletion;
        }
        deletion.token.set(token);
        if deletion.poll() {
            return deletion;
        }
        let weak = Rc::downgrade(&deletion);
        let clear = unsafe {
            profile.ClearBrowsingDataAll(&ClearBrowsingDataCompletedHandler::create(Box::new(
                move |result| {
                    if let Some(deletion) = weak.upgrade() {
                        crate::diagnostics::write(
                            "webview",
                            &format!(
                                "profile data clear answered after {} ms (clear_only={}, ok={}, budget left {} ms)",
                                deletion.started.elapsed().as_millis(),
                                deletion.clear_only,
                                result.is_ok(),
                                deletion
                                    .deadline
                                    .saturating_duration_since(Instant::now())
                                    .as_millis()
                            ),
                        );
                        if let Err(error) = &result {
                            crate::diagnostics::write(
                                "webview",
                                &format!(
                                    "private profile data clear completed with failure: HRESULT 0x{:08x}",
                                    error.code().0 as u32
                                ),
                            );
                        }
                        if deletion.clear_only {
                            deletion.complete_clear(result.is_ok());
                        } else {
                            deletion.request_delete();
                        }
                    }
                    Ok(())
                },
            )))
        };
        deletion.finish_clear_request(clear);
        deletion
    }

    fn finish_clear_request(&self, result: windows::core::Result<()>) {
        if self.poll() {
            return;
        }
        if let Err(error) = result {
            crate::diagnostics::write(
                "webview",
                &format!(
                    "private profile data clear could not start: HRESULT 0x{:08x}",
                    error.code().0 as u32
                ),
            );
            if self.clear_only {
                self.finish(false);
            } else {
                self.request_delete();
            }
            return;
        }
        self.clear_accepted.set(true);
        if self.clear_only
            && let Some(cleared) = self.clear_acknowledged.get()
        {
            self.complete_clear(cleared);
        }
    }

    fn complete_clear(&self, cleared: bool) {
        if self.poll() {
            return;
        }
        let cleared = self.clear_acknowledged.get().unwrap_or(cleared);
        self.clear_acknowledged.set(Some(cleared));
        if !self.clear_accepted.get() {
            return;
        }
        if !cleared {
            self.finish(false);
            return;
        }
        let close = self.close_controller.borrow_mut().take();
        let Some(close) = close else {
            return;
        };
        let closed = close().is_ok();
        self.close_confirmed.set(closed);
        self.finish(closed && Instant::now() < self.deadline);
    }

    fn request_delete(&self) {
        let profile = self.profile.borrow().clone();
        self.request_delete_with(move || {
            profile
                .ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_POINTER))
                .and_then(|profile| unsafe { profile.Delete() })
        });
    }

    fn request_delete_with(&self, delete: impl FnOnce() -> windows::core::Result<()>) {
        if self.poll() || self.delete_requested.replace(true) {
            return;
        }
        match delete() {
            Ok(()) => {
                self.delete_accepted.set(true);
                self.close_after_delete();
            }
            Err(error) => {
                crate::diagnostics::write(
                    "webview",
                    &format!(
                        "private profile Delete failed: HRESULT 0x{:08x}",
                        error.code().0 as u32
                    ),
                );
                self.finish(false);
            }
        }
    }

    fn close_after_delete(&self) {
        if self.poll() || !self.delete_accepted.get() || !self.deletion_acknowledged.get() {
            return;
        }
        if self.close_confirmed.get() {
            self.retire_acknowledged();
            return;
        }
        let close = self.close_controller.borrow_mut().take();
        let Some(close) = close else {
            return;
        };
        let closed = close();
        if let Err(error) = closed {
            crate::diagnostics::write(
                "webview",
                &format!(
                    "private profile cleanup controller close failed: HRESULT 0x{:08x}",
                    error.code().0 as u32
                ),
            );
            self.finish(false);
            return;
        }
        self.close_confirmed.set(true);
        self.retire_acknowledged();
    }

    fn acknowledge(&self) {
        if self.result.get().is_some() || !self.delete_requested.get() || self.poll() {
            return;
        }
        self.deletion_acknowledged.set(true);
        self.close_after_delete();
    }

    fn retire_acknowledged(&self) {
        if !self.delete_accepted.get()
            || !self.close_confirmed.get()
            || !self.deletion_acknowledged.get()
            || self.poll()
        {
            return;
        }
        let retired = self.ledger.retire(&self.name);
        if let Err(error) = &retired {
            crate::diagnostics::write(
                "webview",
                &format!(
                    "private profile deletion acknowledged but ledger retirement failed: {:?}, OS code {:?}",
                    error.kind(),
                    error.raw_os_error()
                ),
            );
        }
        self.finish(retired.is_ok());
    }

    fn finish(&self, ok: bool) {
        if self.result.get().is_some() {
            return;
        }
        self.result.set(Some(ok));
        let close = self.close_controller.borrow_mut().take();
        if let Some(close) = close {
            let _ = close();
        }
        let profile = self.profile.borrow_mut().take();
        if let Some(profile) = profile.filter(|_| !self.clear_only) {
            unsafe {
                let _ = profile.remove_Deleted(self.token.get());
            }
        }
        let done = self.completion.borrow_mut().take();
        if let Some(done) = done {
            done(ok);
        }
    }

    pub fn finished(&self) -> bool {
        self.result.get().is_some()
    }

    pub(crate) fn diagnostic_state(&self) -> String {
        format!(
            "since_start_ms={},result={:?},clear_only={},clear_accepted={},clear_acknowledged={:?},delete_requested={},accepted={},acknowledged={},closed={},expired={}",
            self.started.elapsed().as_millis(),
            self.result.get(),
            self.clear_only,
            self.clear_accepted.get(),
            self.clear_acknowledged.get(),
            self.delete_requested.get(),
            self.delete_accepted.get(),
            self.deletion_acknowledged.get(),
            self.close_confirmed.get(),
            Instant::now() >= self.deadline
        )
    }

    pub fn poll(&self) -> bool {
        if self.result.get().is_none() && Instant::now() >= self.deadline {
            crate::diagnostics::write(
                "webview",
                &format!(
                    "{}: {}",
                    if self.delete_requested.get() {
                        "private profile deletion timed out waiting for Deleted acknowledgement"
                    } else {
                        "private profile deletion timed out waiting for data clear completion"
                    },
                    self.diagnostic_state()
                ),
            );
            self.finish(false);
        }
        self.result.get().is_some()
    }
}

impl Drop for Deletion {
    fn drop(&mut self) {
        self.finish(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const NAME: &str = "fpv12-12345678-1234-1234-1234-123456789abc-7";

    fn seed(root: &std::path::Path, count: usize) -> Vec<String> {
        let names: Vec<_> = (0..count)
            .map(|index| format!("fpv{index:04}-12345678-1234-1234-1234-123456789abc-7"))
            .collect();
        StateFiles::new(root.to_owned())
            .write(FILE, &serde_json::to_vec(&names).unwrap())
            .unwrap();
        names
    }

    #[test]
    fn clear_only_requires_successful_clear_and_close_and_retains_ledger() {
        for (cleared, closed, expired) in [
            (true, true, false),
            (false, true, false),
            (true, false, false),
            (true, true, true),
        ] {
            let mut root = crate::profile::Profile::new().unwrap();
            let ledger = Ledger::open(root.path().to_owned()).unwrap();
            ledger.add(NAME).unwrap();
            let calls = Rc::new(Cell::new(0));
            let observed = calls.clone();
            let result = Rc::new(Cell::new(None));
            let returned = result.clone();
            let closes = Rc::new(Cell::new(0));
            let closed_count = closes.clone();
            let deletion = Deletion {
                profile: RefCell::new(None),
                token: Cell::new(0),
                name: NAME.into(),
                ledger: ledger.clone(),
                completion: RefCell::new(Some(Box::new(move |ok| {
                    observed.set(observed.get() + 1);
                    returned.set(Some(ok));
                }))),
                result: Cell::new(None),
                delete_requested: Cell::new(false),
                delete_accepted: Cell::new(true),
                clear_only: true,
                clear_accepted: Cell::new(true),
                clear_acknowledged: Cell::new(None),
                close_controller: RefCell::new(Some(Box::new(move || {
                    closed_count.set(closed_count.get() + 1);
                    if closed {
                        Ok(())
                    } else {
                        Err(windows::Win32::Foundation::E_FAIL.into())
                    }
                }))),
                close_confirmed: Cell::new(false),
                deletion_acknowledged: Cell::new(false),
                deadline: if expired {
                    Instant::now()
                } else {
                    Instant::now() + Duration::from_secs(10)
                },
                started: Instant::now(),
            };
            deletion.complete_clear(cleared);
            deletion.complete_clear(true);
            deletion.acknowledge();
            assert_eq!(result.get(), Some(cleared && closed && !expired));
            assert_eq!(calls.get(), 1);
            assert_eq!(closes.get(), 1);
            assert!(!deletion.delete_requested.get());
            assert_eq!(
                Ledger::open(root.path().to_owned()).unwrap().names(),
                [NAME]
            );
            drop(deletion);
            drop(ledger);
            root.cleanup(true).unwrap();
        }
    }

    #[test]
    fn clear_only_reentrant_completion_waits_for_close_and_preserves_cancellation() {
        for outcome in [0, 1, 2] {
            let mut root = crate::profile::Profile::new().unwrap();
            let ledger = Ledger::open(root.path().to_owned()).unwrap();
            ledger.add(NAME).unwrap();
            let calls = Rc::new(Cell::new(0));
            let observed = calls.clone();
            let closes = Rc::new(Cell::new(0));
            let closed_count = closes.clone();
            let deletion = Rc::new(Deletion {
                profile: RefCell::new(None),
                token: Cell::new(0),
                name: NAME.into(),
                ledger: ledger.clone(),
                completion: RefCell::new(Some(Box::new(move |ok| {
                    observed.set(observed.get() + 1);
                    assert_eq!(ok, outcome == 0);
                }))),
                result: Cell::new(None),
                delete_requested: Cell::new(false),
                delete_accepted: Cell::new(false),
                clear_only: true,
                clear_accepted: Cell::new(true),
                clear_acknowledged: Cell::new(None),
                close_controller: RefCell::new(None),
                close_confirmed: Cell::new(false),
                deletion_acknowledged: Cell::new(false),
                deadline: Instant::now() + Duration::from_secs(10),
                started: Instant::now(),
            });
            let weak = Rc::downgrade(&deletion);
            *deletion.close_controller.borrow_mut() = Some(Box::new(move || {
                closed_count.set(closed_count.get() + 1);
                let deletion = weak.upgrade().unwrap();
                deletion.complete_clear(true);
                deletion.complete_clear(false);
                assert!(!deletion.finished());
                assert_eq!(deletion.ledger.names(), [NAME]);
                if outcome == 2 {
                    deletion.finish(false);
                }
                if outcome == 1 {
                    Err(windows::Win32::Foundation::E_FAIL.into())
                } else {
                    Ok(())
                }
            }));
            deletion.complete_clear(true);
            assert_eq!(deletion.result.get(), Some(outcome == 0));
            assert_eq!(calls.get(), 1);
            assert_eq!(closes.get(), 1);
            assert_eq!(ledger.names(), [NAME]);
            assert_eq!(
                Ledger::open(root.path().to_owned()).unwrap().names(),
                [NAME]
            );
            deletion.complete_clear(true);
            deletion.complete_clear(false);
            assert_eq!(calls.get(), 1);
            assert_eq!(closes.get(), 1);
            assert!(!deletion.delete_requested.get());
            drop(deletion);
            drop(ledger);
            root.cleanup(true).unwrap();
        }
    }

    #[test]
    fn clear_only_waits_for_request_acceptance_and_keeps_first_callback_result() {
        for (synchronous, accepted, cleared) in [
            (true, true, true),
            (true, false, true),
            (true, true, false),
            (false, true, true),
            (false, false, true),
            (false, true, false),
        ] {
            let mut root = crate::profile::Profile::new().unwrap();
            let ledger = Ledger::open(root.path().to_owned()).unwrap();
            ledger.add(NAME).unwrap();
            let calls = Rc::new(Cell::new(0));
            let observed = calls.clone();
            let closes = Rc::new(Cell::new(0));
            let closed_count = closes.clone();
            let deletion = Deletion {
                profile: RefCell::new(None),
                token: Cell::new(0),
                name: NAME.into(),
                ledger: ledger.clone(),
                completion: RefCell::new(Some(Box::new(move |ok| {
                    observed.set(observed.get() + 1);
                    assert_eq!(ok, accepted && cleared);
                }))),
                result: Cell::new(None),
                delete_requested: Cell::new(false),
                delete_accepted: Cell::new(false),
                clear_only: true,
                clear_accepted: Cell::new(false),
                clear_acknowledged: Cell::new(None),
                close_controller: RefCell::new(Some(Box::new(move || {
                    closed_count.set(closed_count.get() + 1);
                    Ok(())
                }))),
                close_confirmed: Cell::new(false),
                deletion_acknowledged: Cell::new(false),
                deadline: Instant::now() + Duration::from_secs(10),
                started: Instant::now(),
            };
            if synchronous {
                deletion.complete_clear(cleared);
                deletion.complete_clear(!cleared);
                assert_eq!(calls.get(), 0);
                assert_eq!(closes.get(), 0);
                assert!(!deletion.finished());
            }
            deletion.finish_clear_request(if accepted {
                Ok(())
            } else {
                Err(windows::Win32::Foundation::E_FAIL.into())
            });
            if !synchronous {
                assert_eq!(deletion.finished(), !accepted);
                assert_eq!(calls.get(), u32::from(!accepted));
                deletion.complete_clear(cleared);
            }
            assert_eq!(deletion.result.get(), Some(accepted && cleared));
            assert!(!deletion.delete_requested.get());
            deletion.complete_clear(true);
            deletion.finish_clear_request(Ok(()));
            assert_eq!(calls.get(), 1);
            assert_eq!(closes.get(), 1);
            assert_eq!(
                Ledger::open(root.path().to_owned()).unwrap().names(),
                [NAME]
            );
            drop(deletion);
            drop(ledger);
            root.cleanup(true).unwrap();
        }
    }

    #[test]
    fn clear_only_close_reentry_cannot_override_cancellation_or_expiry() {
        for expire in [false, true] {
            let mut root = crate::profile::Profile::new().unwrap();
            let ledger = Ledger::open(root.path().to_owned()).unwrap();
            ledger.add(NAME).unwrap();
            let calls = Rc::new(Cell::new(0));
            let observed = calls.clone();
            let slot = Rc::new(RefCell::new(std::rc::Weak::<Deletion>::new()));
            let reentered = slot.clone();
            let deadline = Instant::now() + Duration::from_secs(if expire { 1 } else { 10 });
            let entered = Rc::new(Cell::new(false));
            let entered_close = entered.clone();
            let deletion = Rc::new(Deletion {
                profile: RefCell::new(None),
                token: Cell::new(0),
                name: NAME.into(),
                ledger: ledger.clone(),
                completion: RefCell::new(Some(Box::new(move |ok| {
                    assert!(!ok);
                    observed.set(observed.get() + 1);
                }))),
                result: Cell::new(None),
                delete_requested: Cell::new(false),
                delete_accepted: Cell::new(true),
                clear_only: true,
                clear_accepted: Cell::new(true),
                clear_acknowledged: Cell::new(None),
                close_controller: RefCell::new(Some(Box::new(move || {
                    entered_close.set(true);
                    let deletion = reentered.borrow().upgrade().unwrap();
                    assert!(!deletion.finished());
                    if expire {
                        std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
                        deletion.poll();
                    } else {
                        deletion.finish(false);
                    }
                    Ok(())
                }))),
                close_confirmed: Cell::new(false),
                deletion_acknowledged: Cell::new(false),
                deadline,
                started: Instant::now(),
            });
            *slot.borrow_mut() = Rc::downgrade(&deletion);
            deletion.complete_clear(true);
            deletion.complete_clear(true);
            assert!(entered.get());
            assert_eq!(deletion.result.get(), Some(false));
            assert_eq!(calls.get(), 1);
            assert_eq!(
                Ledger::open(root.path().to_owned()).unwrap().names(),
                [NAME]
            );
            drop(deletion);
            drop(ledger);
            root.cleanup(true).unwrap();
        }
    }

    #[test]
    fn sweep_cursor_reopens_rotates_failed_names_and_preserves_deletion_evidence() {
        let mut root = crate::profile::Profile::new().unwrap();
        let names = seed(root.path(), 130);
        let original = std::fs::read(root.path().join(FILE)).unwrap();
        let mut seen = BTreeSet::new();
        for expected in [
            names[..64].to_vec(),
            names[64..128].to_vec(),
            [&names[128..], &names[..62]].concat(),
        ] {
            let ledger = Ledger::open(root.path().to_owned()).unwrap();
            let batch = ledger.sweep_batch().unwrap();
            assert_eq!(batch, expected);
            let cursor: String =
                serde_json::from_slice(&std::fs::read(root.path().join(CURSOR_FILE)).unwrap())
                    .unwrap();
            assert_eq!(Some(&cursor), batch.last());
            seen.extend(batch);
            assert_eq!(ledger.names(), names);
            assert_eq!(std::fs::read(root.path().join(FILE)).unwrap(), original);
        }
        assert_eq!(seen.len(), names.len());
        let ledger = Ledger::open(root.path().to_owned()).unwrap();
        ledger.retire(&names[61]).unwrap();
        let batch = Ledger::open(root.path().to_owned())
            .unwrap()
            .sweep_batch()
            .unwrap();
        assert_eq!(batch, names[62..126]);
        drop(ledger);
        root.cleanup(true).unwrap();
    }

    #[test]
    fn malformed_linked_or_unwritable_cursor_preserves_names_and_retry_position() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

        let mut root = crate::profile::Profile::new().unwrap();
        let names = seed(root.path(), 130);
        let ledger = Ledger::open(root.path().to_owned()).unwrap();
        let path = root.path().join(CURSOR_FILE);
        let original = std::fs::read(root.path().join(FILE)).unwrap();
        for bytes in [
            b"[".to_vec(),
            b"\"Default\"".to_vec(),
            vec![b'x'; MAX_CURSOR_BYTES + 1],
        ] {
            std::fs::write(&path, &bytes).unwrap();
            assert!(ledger.sweep_batch().is_err());
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
            assert_eq!(ledger.names(), names);
        }
        std::fs::remove_file(&path).unwrap();
        let previous = root.path().join("prior-cursor.json");
        let bytes = serde_json::to_vec(&names[63]).unwrap();
        std::fs::write(&previous, &bytes).unwrap();
        std::fs::hard_link(&previous, &path).unwrap();
        assert!(ledger.sweep_batch().is_err());
        assert_eq!(std::fs::read(&previous).unwrap(), bytes);
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        let busy = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
            .open(&path)
            .unwrap();
        assert!(
            ledger
                .files
                .read_identified(CURSOR_FILE, MAX_CURSOR_BYTES)
                .is_ok()
        );
        assert!(ledger.sweep_batch().is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(ledger.names(), names);
        assert_eq!(std::fs::read(root.path().join(FILE)).unwrap(), original);
        drop(busy);
        assert_eq!(
            Ledger::open(root.path().to_owned())
                .unwrap()
                .sweep_batch()
                .unwrap(),
            names[64..128]
        );
        drop(ledger);
        root.cleanup(true).unwrap();
    }

    #[test]
    fn ledger_refuses_unknown_names_duplicates_and_incomplete_writes() {
        let mut root = crate::profile::Profile::new().unwrap();
        let ledger = Ledger::open(root.path().to_owned()).unwrap();
        for name in [
            "Default",
            "fpv1-../Default",
            "fpv1-123-4",
            "fpv-12345678-1234-1234-1234-123456789abc-7",
            "fpv12-12345678-1234-1234-1234-123456789abc-7/child",
            "fpv12-12345678-1234-1234-1234-123456789ab😀-7",
        ] {
            assert!(ledger.add(name).is_err());
        }
        ledger.add(NAME).unwrap();
        std::fs::write(root.path().join(".private-profiles.partial"), b"[\"").unwrap();
        assert_eq!(
            Ledger::open(root.path().to_owned()).unwrap().names(),
            [NAME]
        );
        std::fs::write(root.path().join(FILE), format!("[\"{NAME}\",\"{NAME}\"]")).unwrap();
        assert!(Ledger::open(root.path().to_owned()).is_err());
        std::fs::write(root.path().join(FILE), b"[\"").unwrap();
        assert!(Ledger::open(root.path().to_owned()).is_err());
        drop(ledger);
        root.cleanup(true).unwrap();
    }

    #[test]
    fn failed_ledger_write_keeps_prior_memory_and_hardlinks_are_rejected() {
        let mut root = crate::profile::Profile::new().unwrap();
        let ledger = Ledger::open(root.path().to_owned()).unwrap();
        ledger.add(NAME).unwrap();
        let path = root.path().join(FILE);
        let previous = root.path().join("prior-ledger");
        std::fs::rename(&path, &previous).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(
            ledger
                .add("fpv13-12345678-1234-1234-1234-123456789abc-8")
                .is_err()
        );
        assert_eq!(ledger.names(), [NAME]);
        std::fs::remove_dir(&path).unwrap();
        std::fs::hard_link(&previous, &path).unwrap();
        assert!(Ledger::open(root.path().to_owned()).is_err());
        assert_eq!(
            std::fs::read(&previous).unwrap(),
            serde_json::to_vec(&[NAME]).unwrap()
        );
        drop(ledger);
        root.cleanup(true).unwrap();
    }

    #[test]
    fn unsolicited_and_late_deletion_acknowledgements_preserve_evidence() {
        let mut root = crate::profile::Profile::new().unwrap();
        let ledger = Ledger::open(root.path().to_owned()).unwrap();
        ledger.add(NAME).unwrap();
        let calls = Rc::new(Cell::new(0));
        let done = calls.clone();
        let deletion = Deletion {
            profile: RefCell::new(None),
            token: Cell::new(0),
            name: NAME.into(),
            ledger: ledger.clone(),
            completion: RefCell::new(Some(Box::new(move |ok| {
                assert!(!ok);
                done.set(done.get() + 1);
            }))),
            result: Cell::new(None),
            delete_requested: Cell::new(false),
            delete_accepted: Cell::new(true),
            clear_only: false,
            clear_accepted: Cell::new(true),
            clear_acknowledged: Cell::new(None),
            close_controller: RefCell::new(None),
            close_confirmed: Cell::new(true),
            deletion_acknowledged: Cell::new(false),
            deadline: Instant::now(),
            started: Instant::now(),
        };
        deletion.acknowledge();
        assert!(!deletion.finished());
        assert_eq!(calls.get(), 0);
        assert_eq!(
            Ledger::open(root.path().to_owned()).unwrap().names(),
            [NAME]
        );
        deletion.delete_requested.set(true);
        assert!(deletion.poll());
        deletion.acknowledge();
        deletion.acknowledge();
        assert_eq!(calls.get(), 1);
        assert_eq!(
            Ledger::open(root.path().to_owned()).unwrap().names(),
            [NAME]
        );
        drop(deletion);
        drop(ledger);
        root.cleanup(true).unwrap();
    }

    #[test]
    fn expired_callbacks_before_poll_preserve_evidence_and_do_not_start_deletion() {
        for requested in [false, true] {
            let mut root = crate::profile::Profile::new().unwrap();
            let ledger = Ledger::open(root.path().to_owned()).unwrap();
            ledger.add(NAME).unwrap();
            let calls = Rc::new(Cell::new(0));
            let done = calls.clone();
            let deletion = Deletion {
                profile: RefCell::new(None),
                token: Cell::new(0),
                name: NAME.into(),
                ledger: ledger.clone(),
                completion: RefCell::new(Some(Box::new(move |ok| {
                    assert!(!ok);
                    done.set(done.get() + 1);
                }))),
                result: Cell::new(None),
                delete_requested: Cell::new(requested),
                delete_accepted: Cell::new(true),
                clear_only: false,
                clear_accepted: Cell::new(true),
                clear_acknowledged: Cell::new(None),
                close_controller: RefCell::new(None),
                close_confirmed: Cell::new(true),
                deletion_acknowledged: Cell::new(false),
                deadline: Instant::now(),
                started: Instant::now(),
            };
            if requested {
                deletion.acknowledge();
            } else {
                deletion.request_delete();
            }
            assert_eq!(deletion.result.get(), Some(false));
            assert_eq!(deletion.delete_requested.get(), requested);
            assert_eq!(ledger.names(), [NAME]);
            assert_eq!(
                Ledger::open(root.path().to_owned()).unwrap().names(),
                [NAME]
            );
            deletion.request_delete();
            deletion.acknowledge();
            assert!(deletion.poll());
            drop(deletion);
            assert_eq!(calls.get(), 1);
            drop(ledger);
            root.cleanup(true).unwrap();
        }
    }

    #[test]
    fn deletion_keeps_controller_until_accepted_and_acknowledged() {
        for (synchronous, accepted, acknowledged) in [
            (true, true, true),
            (false, true, true),
            (true, false, true),
            (false, true, false),
        ] {
            let mut root = crate::profile::Profile::new().unwrap();
            let ledger = Ledger::open(root.path().to_owned()).unwrap();
            ledger.add(NAME).unwrap();
            let closes = Rc::new(Cell::new(0));
            let observed = closes.clone();
            let result = Rc::new(Cell::new(None));
            let returned = result.clone();
            let deletion = Deletion {
                profile: RefCell::new(None),
                token: Cell::new(0),
                name: NAME.into(),
                ledger: ledger.clone(),
                completion: RefCell::new(Some(Box::new(move |ok| returned.set(Some(ok))))),
                result: Cell::new(None),
                delete_requested: Cell::new(false),
                delete_accepted: Cell::new(false),
                clear_only: false,
                clear_accepted: Cell::new(true),
                clear_acknowledged: Cell::new(None),
                close_controller: RefCell::new(Some(Box::new(move || {
                    observed.set(observed.get() + 1);
                    Ok(())
                }))),
                close_confirmed: Cell::new(false),
                deletion_acknowledged: Cell::new(false),
                deadline: Instant::now() + Duration::from_secs(if acknowledged { 10 } else { 1 }),
                started: Instant::now(),
            };
            deletion.request_delete_with(|| {
                if synchronous {
                    deletion.acknowledge();
                }
                assert!(!deletion.finished());
                assert_eq!(closes.get(), 0);
                assert_eq!(ledger.names(), [NAME]);
                if accepted {
                    Ok(())
                } else {
                    Err(windows::Win32::Foundation::E_FAIL.into())
                }
            });
            if !synchronous {
                assert_eq!(closes.get(), 0);
                assert_eq!(result.get(), None);
                assert_eq!(ledger.names(), [NAME]);
                if acknowledged {
                    deletion.acknowledge();
                } else {
                    std::thread::sleep(deletion.deadline.saturating_duration_since(Instant::now()));
                    assert!(deletion.poll());
                }
            }
            assert_eq!(closes.get(), 1);
            assert_eq!(result.get(), Some(accepted && acknowledged));
            assert_eq!(ledger.names().is_empty(), accepted && acknowledged);
            deletion.acknowledge();
            assert_eq!(closes.get(), 1);
            drop(deletion);
            drop(ledger);
            root.cleanup(true).unwrap();
        }
    }

    #[test]
    fn requested_deletion_acknowledgement_retires_once_after_durable_write() {
        let mut root = crate::profile::Profile::new().unwrap();
        let ledger = Ledger::open(root.path().to_owned()).unwrap();
        ledger.add(NAME).unwrap();
        let calls = Rc::new(Cell::new(0));
        let done = calls.clone();
        let checked_ledger = ledger.clone();
        let deletion = Deletion {
            profile: RefCell::new(None),
            token: Cell::new(0),
            name: NAME.into(),
            ledger: ledger.clone(),
            completion: RefCell::new(Some(Box::new(move |ok| {
                assert!(ok);
                assert!(checked_ledger.names().is_empty());
                done.set(done.get() + 1);
            }))),
            result: Cell::new(None),
            delete_requested: Cell::new(true),
            delete_accepted: Cell::new(true),
            clear_only: false,
            clear_accepted: Cell::new(true),
            clear_acknowledged: Cell::new(None),
            close_controller: RefCell::new(None),
            close_confirmed: Cell::new(true),
            deletion_acknowledged: Cell::new(false),
            deadline: Instant::now() + Duration::from_secs(10),
            started: Instant::now(),
        };
        deletion.acknowledge();
        assert!(deletion.finished());
        assert!(
            Ledger::open(root.path().to_owned())
                .unwrap()
                .names()
                .is_empty()
        );
        deletion.acknowledge();
        drop(deletion);
        assert_eq!(calls.get(), 1);
        drop(ledger);
        root.cleanup(true).unwrap();
    }

    #[test]
    fn failed_acknowledgement_write_cannot_be_retried_by_a_late_callback() {
        let mut root = crate::profile::Profile::new().unwrap();
        let ledger = Ledger::open(root.path().to_owned()).unwrap();
        ledger.add(NAME).unwrap();
        let path = root.path().join(FILE);
        let backup = root.path().join("retained-ledger.json");
        std::fs::rename(&path, &backup).unwrap();
        std::fs::create_dir(&path).unwrap();
        let calls = Rc::new(Cell::new(0));
        let done = calls.clone();
        let deletion = Deletion {
            profile: RefCell::new(None),
            token: Cell::new(0),
            name: NAME.into(),
            ledger: ledger.clone(),
            completion: RefCell::new(Some(Box::new(move |ok| {
                assert!(!ok);
                done.set(done.get() + 1);
            }))),
            result: Cell::new(None),
            delete_requested: Cell::new(true),
            delete_accepted: Cell::new(true),
            clear_only: false,
            clear_accepted: Cell::new(true),
            clear_acknowledged: Cell::new(None),
            close_controller: RefCell::new(None),
            close_confirmed: Cell::new(true),
            deletion_acknowledged: Cell::new(false),
            deadline: Instant::now() + Duration::from_secs(10),
            started: Instant::now(),
        };
        deletion.acknowledge();
        assert!(deletion.finished());
        assert_eq!(ledger.names(), [NAME]);
        std::fs::remove_dir(&path).unwrap();
        std::fs::rename(&backup, &path).unwrap();
        deletion.acknowledge();
        assert_eq!(
            Ledger::open(root.path().to_owned()).unwrap().names(),
            [NAME]
        );
        assert_eq!(calls.get(), 1);
        drop(deletion);
        drop(ledger);
        root.cleanup(true).unwrap();
    }

    #[test]
    fn acknowledgement_waits_for_close_and_failed_or_cancelled_close_keeps_ledger() {
        for outcome in [0, 1, 2] {
            let mut root = crate::profile::Profile::new().unwrap();
            let ledger = Ledger::open(root.path().to_owned()).unwrap();
            ledger.add(NAME).unwrap();
            let calls = Rc::new(Cell::new(0));
            let observed = calls.clone();
            let deletion = Rc::new(Deletion {
                profile: RefCell::new(None),
                token: Cell::new(0),
                name: NAME.into(),
                ledger: ledger.clone(),
                completion: RefCell::new(Some(Box::new(move |ok| {
                    assert_eq!(ok, outcome == 0);
                    observed.set(observed.get() + 1);
                }))),
                result: Cell::new(None),
                delete_requested: Cell::new(true),
                delete_accepted: Cell::new(true),
                clear_only: false,
                clear_accepted: Cell::new(true),
                clear_acknowledged: Cell::new(None),
                close_controller: RefCell::new(None),
                close_confirmed: Cell::new(false),
                deletion_acknowledged: Cell::new(false),
                deadline: Instant::now() + Duration::from_secs(10),
                started: Instant::now(),
            });
            deletion.acknowledge();
            assert_eq!(ledger.names(), [NAME]);
            assert_eq!(calls.get(), 0);
            let weak = Rc::downgrade(&deletion);
            *deletion.close_controller.borrow_mut() = Some(Box::new(move || {
                let deletion = weak.upgrade().unwrap();
                deletion.acknowledge();
                assert_eq!(deletion.ledger.names(), [NAME]);
                assert!(!deletion.finished());
                if outcome == 2 {
                    deletion.finish(false);
                }
                if outcome == 1 {
                    Err(windows::Win32::Foundation::E_FAIL.into())
                } else {
                    Ok(())
                }
            }));
            deletion.close_after_delete();
            assert_eq!(calls.get(), 1);
            if outcome == 0 {
                assert!(ledger.names().is_empty());
            } else {
                assert_eq!(ledger.names(), [NAME]);
            }
            deletion.acknowledge();
            assert_eq!(calls.get(), 1);
            drop(deletion);
            drop(ledger);
            root.cleanup(true).unwrap();
        }
    }

    #[test]
    fn expired_acknowledgement_closes_cleanup_controller_without_retiring_evidence() {
        let mut root = crate::profile::Profile::new().unwrap();
        let ledger = Ledger::open(root.path().to_owned()).unwrap();
        ledger.add(NAME).unwrap();
        let closed = Rc::new(Cell::new(0));
        let observed = closed.clone();
        let deletion = Deletion {
            profile: RefCell::new(None),
            token: Cell::new(0),
            name: NAME.into(),
            ledger: ledger.clone(),
            completion: RefCell::new(Some(Box::new(|ok| assert!(!ok)))),
            result: Cell::new(None),
            delete_requested: Cell::new(true),
            delete_accepted: Cell::new(true),
            clear_only: false,
            clear_accepted: Cell::new(true),
            clear_acknowledged: Cell::new(None),
            close_controller: RefCell::new(Some(Box::new(move || {
                observed.set(observed.get() + 1);
                Ok(())
            }))),
            close_confirmed: Cell::new(false),
            deletion_acknowledged: Cell::new(false),
            deadline: Instant::now(),
            started: Instant::now(),
        };
        deletion.acknowledge();
        assert_eq!(closed.get(), 1);
        assert_eq!(ledger.names(), [NAME]);
        assert_eq!(deletion.result.get(), Some(false));
        deletion.close_after_delete();
        deletion.acknowledge();
        assert_eq!(closed.get(), 1);
        assert_eq!(ledger.names(), [NAME]);
        drop(deletion);
        drop(ledger);
        root.cleanup(true).unwrap();
    }

    #[test]
    fn deletion_timeout_retains_record_and_completes_only_once() {
        let mut root = crate::profile::Profile::new().unwrap();
        let ledger = Ledger::open(root.path().to_owned()).unwrap();
        ledger.add(NAME).unwrap();
        let calls = Rc::new(Cell::new(0));
        let done = calls.clone();
        let deletion = Deletion {
            profile: RefCell::new(None),
            token: Cell::new(0),
            name: NAME.into(),
            ledger: ledger.clone(),
            completion: RefCell::new(Some(Box::new(move |ok| {
                assert!(!ok);
                done.set(done.get() + 1);
            }))),
            result: Cell::new(None),
            delete_requested: Cell::new(false),
            delete_accepted: Cell::new(true),
            clear_only: false,
            clear_accepted: Cell::new(true),
            clear_acknowledged: Cell::new(None),
            close_controller: RefCell::new(None),
            close_confirmed: Cell::new(true),
            deletion_acknowledged: Cell::new(false),
            deadline: Instant::now(),
            started: Instant::now(),
        };
        assert!(deletion.poll());
        assert!(deletion.poll());
        drop(deletion);
        assert_eq!(calls.get(), 1);
        assert_eq!(
            Ledger::open(root.path().to_owned()).unwrap().names(),
            [NAME]
        );
        drop(ledger);
        root.cleanup(true).unwrap();
    }
}
