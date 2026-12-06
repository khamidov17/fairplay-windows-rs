use fp_windows::state_files::StateFiles;
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::io;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{ClearBrowsingDataCompletedHandler, ProfileDeletedEventHandler, take_pwstr};
use windows::core::{Interface, PWSTR};

const FILE: &str = "private-profiles.json";
const MAX_BYTES: usize = 128 * 1024;
const MAX_NAMES: usize = 1024;
pub const SWEEP_BATCH: usize = 64;

type Completion = Box<dyn FnOnce(bool)>;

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
    deadline: Instant,
}

impl Deletion {
    pub fn start(profile: ICoreWebView2Profile, ledger: Rc<Ledger>, done: Completion) -> Rc<Self> {
        let mut name = PWSTR::null();
        let name = unsafe { profile.ProfileName(&mut name) }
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
        let profile = profile.cast::<ICoreWebView2Profile8>().ok();
        let deletion = Rc::new(Self {
            profile: RefCell::new(profile),
            token: Cell::new(0),
            name,
            ledger,
            completion: RefCell::new(Some(done)),
            result: Cell::new(None),
            delete_requested: Cell::new(false),
            deadline: Instant::now() + Duration::from_secs(10),
        });
        let profile = deletion.profile.borrow().clone();
        let Some(profile) = profile.filter(|_| {
            owned_name(&deletion.name) && deletion.ledger.names.borrow().contains(&deletion.name)
        }) else {
            deletion.finish(false);
            return deletion;
        };
        let weak = Rc::downgrade(&deletion);
        let mut token = 0;
        let subscribed = unsafe {
            profile.add_Deleted(
                &ProfileDeletedEventHandler::create(Box::new(move |_, _| {
                    if let Some(deletion) = weak.upgrade() {
                        let saved = deletion.ledger.retire(&deletion.name).is_ok();
                        deletion.finish(saved);
                    }
                    Ok(())
                })),
                &mut token,
            )
        };
        if subscribed.is_err() {
            deletion.finish(false);
            return deletion;
        }
        deletion.token.set(token);
        let weak = Rc::downgrade(&deletion);
        let clear = unsafe {
            profile.ClearBrowsingDataAll(&ClearBrowsingDataCompletedHandler::create(Box::new(
                move |_result| {
                    if let Some(deletion) = weak.upgrade() {
                        deletion.request_delete();
                    }
                    Ok(())
                },
            )))
        };
        if clear.is_err() {
            deletion.request_delete();
        }
        deletion
    }

    fn request_delete(&self) {
        if self.result.get().is_some() || self.delete_requested.replace(true) {
            return;
        }
        let profile = self.profile.borrow().clone();
        if profile.is_none_or(|profile| unsafe { profile.Delete().is_err() }) {
            self.finish(false);
        }
    }

    fn finish(&self, ok: bool) {
        if self.result.get().is_some() {
            return;
        }
        self.result.set(Some(ok));
        let profile = self.profile.borrow_mut().take();
        if let Some(profile) = profile {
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

    pub fn poll(&self) -> bool {
        if self.result.get().is_none() && Instant::now() >= self.deadline {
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
            deadline: Instant::now(),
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
