//! Applying a staged update, the first-start health check and the rollback.
//!
//! ```text
//! Staged --helper swaps--> Swapping --> Swapped --new app confirms--> Confirmed
//!                                          |  (no confirmation within the timeout, the new app died,
//!                                          |   or it was started too often without confirming)
//!                                          +--------------------------------------> RolledBack
//! ```
//! The swap is two directory renames inside one volume (`current` -> `previous`, `staged\app` -> `current`), done by a
//! copy of the app in `updater\` because a running app's own folder cannot be renamed. The journal makes every
//! half-finished state recoverable; `previous` is deleted only after the new version confirmed itself healthy.

use crate::cache;
use crate::download::Sleeper;
use crate::error::{Result, UpdateError};
use crate::extract::{Manifest, verify_tree};
use crate::fsutil::{
    read_limited, remove_dir_all_if_exists, remove_file_if_exists, unix_now, write_atomic,
};
use crate::paths::{Layout, MAIN_EXE, WATCHDOG_EXE};
use fp_core::update::{UpdateContext, is_newer};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The new version must confirm within this many polls of 500 ms (60 s).
pub const HEALTH_POLLS: u32 = 120;
pub const HEALTH_POLL: Duration = Duration::from_millis(500);
pub const PARENT_EXIT_TIMEOUT: Duration = Duration::from_secs(60);
/// Starts of an unconfirmed new version before the next start rolls back instead.
pub const MAX_UNCONFIRMED_STARTS: u32 = 2;
/// An in-progress journal state younger than this means "the updater is working": do not start another app.
pub const BUSY_SECONDS: u64 = 120;
const RENAME_TRIES: u32 = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Staged,
    Swapping,
    Swapped,
    #[serde(rename = "rollingback")]
    RollingBack,
    Confirmed,
    #[serde(rename = "rolledback")]
    RolledBack,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Journal {
    pub state: State,
    pub from: String,
    pub to: String,
    pub starts: u32,
    pub updated: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl Journal {
    pub fn read(layout: &Layout) -> Option<Journal> {
        Self::load(layout).ok().flatten()
    }

    pub fn load(layout: &Layout) -> Result<Option<Journal>> {
        let path = layout.journal();
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            return Err(UpdateError::Journal("journal is not a regular file"));
        }
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
                FILE_SHARE_READ,
            };
            if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(UpdateError::Journal("journal is a reparse point"));
            }
            options
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE);
        }
        let file = options.open(path)?;
        let opened = file.metadata()?;
        if !opened.is_file() {
            return Err(UpdateError::Journal("journal is not a regular file"));
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if opened.file_attributes()
                & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
                != 0
            {
                return Err(UpdateError::Journal("journal is a reparse point"));
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if metadata.dev() != opened.dev() || metadata.ino() != opened.ino() {
                return Err(UpdateError::Journal("journal changed while opening"));
            }
        }
        let mut bytes = Vec::new();
        use std::io::Read;
        file.take(16 * 1024 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > 16 * 1024 {
            return Err(UpdateError::Journal("journal is too large"));
        }
        let journal: Self =
            serde_json::from_slice(&bytes).map_err(|_| UpdateError::Journal("invalid journal"))?;
        journal.validate()?;
        Ok(Some(journal))
    }

    fn validate(&self) -> Result<()> {
        if !crate::paths::valid_version_component(&self.from)
            || !crate::paths::valid_version_component(&self.to)
        {
            return Err(UpdateError::Journal("invalid version directory"));
        }
        Ok(())
    }

    pub fn write(&self, layout: &Layout) -> Result<()> {
        self.validate()?;
        let bytes = serde_json::to_vec(self).map_err(|_| UpdateError::Journal("cannot encode"))?;
        write_atomic(&layout.journal(), &bytes)?;
        Ok(())
    }

    fn at(state: State, from: &str, to: &str, now: u64) -> Self {
        Self {
            state,
            from: from.to_owned(),
            to: to.to_owned(),
            starts: 0,
            updated: now,
            reason: None,
        }
    }
}

/// Is an exam (or anything that forbids replacing the app) going on? The shell implements it from its own state; the
/// helper process uses [`MarkerActivity`].
pub trait ExamActivity {
    fn context(&self) -> UpdateContext;
}

/// The lock markers written by the lock code (`locked.marker`, `prelock.marker` in the data folder). A marker means
/// "locked": a stale one left by a crash blocks updating until the app has recovered it, which is the safe side.
pub struct MarkerActivity {
    pub data_dir: PathBuf,
}

impl ExamActivity for MarkerActivity {
    fn context(&self) -> UpdateContext {
        let locked = [
            crate::paths::LOCK_MARKER,
            crate::paths::PRELOCK_MARKER,
            crate::paths::ACTIVE_EXAM_MARKER,
            "native-lock.dat",
            "native-lock.dev.dat",
        ]
        .into_iter()
        .any(|name| {
            !matches!(
                fs::symlink_metadata(self.data_dir.join(name)),
                Err(error) if error.kind() == io::ErrorKind::NotFound
            )
        });
        #[cfg(windows)]
        let locked = locked
            || [
                r"Software\FairPlay\NativeLock",
                r"Software\FairPlay-Dev\NativeLock",
            ]
            .into_iter()
            .any(|key| fp_windows::native_store::saved_registry_state(key).unwrap_or(true));
        UpdateContext {
            installed: true,
            locked,
            exam_bound: false,
            device_preview: false,
        }
    }
}

pub trait AppProcess {
    fn has_exited(&mut self) -> bool;
    fn kill(&mut self) -> bool;
}

pub trait UpdateGuard {}

pub trait Launcher {
    fn operation_guard(&self, layout: &Layout) -> io::Result<Box<dyn UpdateGuard>>;
    fn exclude_app(&self) -> io::Result<Box<dyn UpdateGuard>>;
    fn start_app(&self, exe: &Path, args: &[&str]) -> io::Result<Box<dyn AppProcess>>;
    fn spawn_helper(&self, exe: &Path, args: &[String]) -> io::Result<()>;
}

pub trait ParentWaiter {
    /// True when the process is gone (or never existed), false on timeout.
    fn wait_exit(&self, pid: u32, timeout: Duration) -> bool;
}

fn rename_retry(from: &Path, to: &Path, sleeper: &dyn Sleeper) -> io::Result<()> {
    let mut last = None;
    for attempt in 0..RENAME_TRIES {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last = Some(e);
                if attempt + 1 < RENAME_TRIES {
                    sleeper.sleep(Duration::from_millis(250));
                }
            }
        }
    }
    Err(last.unwrap_or_else(|| io::Error::other("rename failed")))
}

fn copy_flat(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            fs::copy(entry.path(), to.join(entry.file_name()))?;
        }
    }
    Ok(())
}

pub fn staged_app_dir(layout: &Layout, version: &str) -> PathBuf {
    layout.staged(version).join("app")
}

pub fn load_manifest(layout: &Layout, version: &str) -> Result<Manifest> {
    if !crate::paths::valid_version_component(version) {
        return Err(UpdateError::BadPackage("invalid version directory"));
    }
    if !update_directory_present(layout, &layout.staged(version))? {
        return Err(UpdateError::BadPackage(
            "staged version directory is missing",
        ));
    }
    let bytes = read_limited(
        &layout.staged(version).join("manifest.json"),
        4 * 1024 * 1024,
    )
    .map_err(|_| UpdateError::BadPackage("no staged manifest"))?;
    let manifest: Manifest =
        serde_json::from_slice(&bytes).map_err(|_| UpdateError::BadPackage("bad manifest"))?;
    if manifest.version != version {
        return Err(UpdateError::BadPackage("manifest version differs"));
    }
    Ok(manifest)
}

/// Shell side: check every gate, re-verify the staged files, journal the intent and start the helper. The caller
/// exits right after `Ok` (with `fp_core::update::APPLY_ON_HOST_EXIT_CODE` when it runs on the exam desktop).
pub fn begin_apply(
    layout: &Layout,
    staged_version: &str,
    current_version: &str,
    activity: &dyn ExamActivity,
    launcher: &dyn Launcher,
    own_pid: u32,
    now: u64,
) -> Result<()> {
    if !crate::paths::valid_version_component(staged_version)
        || !crate::paths::valid_version_component(current_version)
    {
        return Err(UpdateError::Journal("invalid version directory"));
    }
    if let Some(journal) = Journal::load(layout)? {
        match journal.state {
            State::Confirmed | State::RolledBack => {}
            State::Staged if now.saturating_sub(journal.updated) >= BUSY_SECONDS => {}
            _ => return Err(UpdateError::Journal("another update requires recovery")),
        }
    }
    activity
        .context()
        .may_install()
        .map_err(UpdateError::Refused)?;
    if !is_newer(staged_version, current_version) {
        return Err(UpdateError::NotNewer);
    }
    let manifest = load_manifest(layout, staged_version)?;
    verify_tree(&staged_app_dir(layout, staged_version), &manifest)?;
    let helper_dir = layout.helper_dir();
    remove_dir_all_if_exists(&helper_dir)?;
    copy_flat(&layout.current(), &helper_dir)?;
    activity
        .context()
        .may_install()
        .map_err(UpdateError::Refused)?;
    Journal::at(State::Staged, current_version, staged_version, now).write(layout)?;
    launcher.spawn_helper(
        &helper_dir.join(MAIN_EXE),
        &[
            "--apply-update".to_owned(),
            "--wait-pid".to_owned(),
            own_pid.to_string(),
        ],
    )?;
    Ok(())
}

/// Shell side, after [`startup_check`] said `RollbackNow`: start the helper in rollback mode, then exit.
pub fn begin_rollback(layout: &Layout, launcher: &dyn Launcher, own_pid: u32) -> Result<()> {
    if !Journal::load(layout)?.is_some_and(|journal| journal.state == State::Swapped) {
        return Err(UpdateError::Journal("no swapped update to roll back"));
    }
    MarkerActivity {
        data_dir: layout.data_dir(),
    }
    .context()
    .may_install()
    .map_err(UpdateError::Refused)?;
    let helper_dir = layout.helper_dir();
    remove_dir_all_if_exists(&helper_dir)?;
    // The helper must not run from `current\` (it is about to be renamed away): use the preserved copy of the app.
    copy_flat(&layout.current(), &helper_dir)?;
    launcher.spawn_helper(
        &helper_dir.join(MAIN_EXE),
        &[
            "--rollback-update".to_owned(),
            "--wait-pid".to_owned(),
            own_pid.to_string(),
        ],
    )?;
    Ok(())
}

pub fn begin_recovery(layout: &Layout, launcher: &dyn Launcher, own_pid: u32) -> Result<()> {
    if !Journal::load(layout)?.is_some_and(|journal| {
        matches!(
            journal.state,
            State::Staged | State::Swapping | State::RollingBack
        )
    }) {
        return Err(UpdateError::Journal("no interrupted update to recover"));
    }
    MarkerActivity {
        data_dir: layout.data_dir(),
    }
    .context()
    .may_install()
    .map_err(UpdateError::Refused)?;
    let source = if layout.main_exe().is_file() {
        layout.current()
    } else {
        layout.previous()
    };
    let helper_dir = layout.helper_dir();
    remove_dir_all_if_exists(&helper_dir)?;
    copy_flat(&source, &helper_dir)?;
    MarkerActivity {
        data_dir: layout.data_dir(),
    }
    .context()
    .may_install()
    .map_err(UpdateError::Refused)?;
    launcher.spawn_helper(
        &helper_dir.join(MAIN_EXE),
        &[
            "--recover-update".to_owned(),
            "--wait-pid".to_owned(),
            own_pid.to_string(),
        ],
    )?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartupAction {
    /// Normal start.
    Proceed,
    /// First start of a new version: run the health checks and call [`confirm_healthy`] when they pass.
    ProceedFirstStart {
        version: String,
        attempt: u32,
    },
    /// The new version failed to confirm in too many starts: call [`begin_rollback`] and exit.
    RollbackNow,
    RecoveryRequired,
    SetupRecoveryRequired,
    /// The updater is working right now: do not start; try again in a few seconds.
    UpdaterBusy,
}

/// Called by the app at the very start (before any window, before the lock code).
pub fn startup_check(layout: &Layout, running_version: &str, now: u64) -> StartupAction {
    if crate::setup_transaction::pending(layout) {
        return StartupAction::SetupRecoveryRequired;
    }
    let mut journal = match Journal::load(layout) {
        Ok(Some(journal)) => journal,
        Ok(None) => return StartupAction::Proceed,
        Err(_) => return StartupAction::UpdaterBusy,
    };
    let fresh = now.saturating_sub(journal.updated) < BUSY_SECONDS;
    match journal.state {
        State::Confirmed | State::RolledBack => StartupAction::Proceed,
        State::Staged | State::Swapping | State::RollingBack if fresh => StartupAction::UpdaterBusy,
        State::Staged | State::Swapping | State::RollingBack => {
            #[cfg(windows)]
            let Ok(_gate) = fp_windows::lock_marker::OperationGuard::acquire(&layout.data_dir())
            else {
                return StartupAction::UpdaterBusy;
            };
            StartupAction::RecoveryRequired
        }
        State::Swapped => {
            if running_version != journal.to {
                return StartupAction::Proceed;
            }
            journal.starts = journal.starts.saturating_add(1);
            journal.updated = now;
            if journal.starts > MAX_UNCONFIRMED_STARTS {
                if journal.write(layout).is_err() {
                    return StartupAction::UpdaterBusy;
                }
                return StartupAction::RollbackNow;
            }
            let attempt = journal.starts;
            if journal.write(layout).is_err() {
                return StartupAction::UpdaterBusy;
            }
            StartupAction::ProceedFirstStart {
                version: journal.to,
                attempt,
            }
        }
    }
}

/// What the first-start health check looks at. `webview2_present` comes from [`crate::webview2`].
pub fn first_start_failures(layout: &Layout, webview2_present: bool) -> Vec<&'static str> {
    let mut failures = Vec::new();
    for exe in [MAIN_EXE, WATCHDOG_EXE] {
        if !layout.current().join(exe).is_file() {
            failures.push(if exe == MAIN_EXE {
                "main exe missing"
            } else {
                "watchdog exe missing"
            });
        }
    }
    let probe = layout
        .data_dir()
        .join(format!(".health-{}", std::process::id()));
    let writable = (|| -> io::Result<()> {
        use std::io::Write;
        #[cfg(windows)]
        let _parents = crate::win::secure_dir::InstallRootGuard::hold_parents(&probe)?;
        fs::create_dir_all(layout.data_dir())?;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)?;
        let written = file.write_all(b"ok").and_then(|()| file.sync_all());
        drop(file);
        let removed = fs::remove_file(&probe);
        written.and(removed)
    })()
    .is_ok();
    if !writable {
        failures.push("data folder not writable");
    }
    if !webview2_present {
        failures.push("WebView2 runtime missing");
    }
    failures
}

/// The new version reports itself healthy. The helper (waiting for `health.ok`) then finishes; if the helper is gone,
/// this removes `previous` itself.
pub fn confirm_healthy(layout: &Layout, version: &str, now: u64) -> Result<()> {
    let Some(mut journal) = Journal::load(layout)? else {
        return Ok(());
    };
    if journal.state != State::Swapped || journal.to != version {
        return Ok(());
    }
    crate::install::record_updated_version(layout, version, now)?;
    write_atomic(&layout.health_file(), version.as_bytes())?;
    journal.state = State::Confirmed;
    journal.updated = now;
    journal.write(layout)?;
    let _ = remove_dir_all_if_exists(&layout.previous());
    let _ = remove_dir_all_if_exists(&layout.staging());
    Ok(())
}

/// Restore folders after a helper that died between its two renames. Idempotent.
pub(crate) fn directory_present(path: &Path) -> Result<bool> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(UpdateError::Journal("update directory is a reparse point"));
        }
    }
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(UpdateError::Journal(
            "update directory is not a regular directory",
        ));
    }
    Ok(true)
}

pub(crate) fn update_directory_present(layout: &Layout, path: &Path) -> Result<bool> {
    let root = layout.root();
    let relative = path
        .strip_prefix(&root)
        .map_err(|_| UpdateError::Journal("directory is outside the install root"))?;
    let mut current = root;
    if !directory_present(&current)? {
        return Ok(false);
    }
    for component in relative.components() {
        if !matches!(component, std::path::Component::Normal(_)) {
            return Err(UpdateError::Journal("invalid update directory component"));
        }
        current.push(component);
        if !directory_present(&current)? {
            return Ok(false);
        }
    }
    Ok(true)
}

pub fn recover_interrupted(layout: &Layout, now: u64) -> Result<()> {
    let Some(mut journal) = Journal::load(layout)? else {
        return Ok(());
    };
    if !matches!(journal.state, State::Swapping | State::RollingBack) {
        return Ok(());
    }
    let (current, previous) = (layout.current(), layout.previous());
    let current_present = update_directory_present(layout, &current)?;
    let previous_present = update_directory_present(layout, &previous)?;
    if journal.state == State::RollingBack {
        let failed_present = update_directory_present(layout, &layout.root().join("failed"))?;
        match (current_present, previous_present, failed_present) {
            (true, true, false) | (false, true, false | true) => {
                swap_back(layout, &crate::download::ThreadSleeper)?;
            }
            (true, false, _) => {
                if !crate::fsutil::single_file_present(&layout.main_exe())? {
                    return Err(UpdateError::Journal(
                        "rollback recovery has no restored application",
                    ));
                }
            }
            _ => return Err(UpdateError::Journal("ambiguous interrupted rollback")),
        }
        crate::install::record_updated_version(layout, &journal.from, now)?;
        journal.state = State::RolledBack;
        journal.updated = now;
        journal.write(layout)?;
        cache::add_rejected(&layout.update_state(), &journal.to);
        let _ = remove_dir_all_if_exists(&layout.root().join("failed"));
        let _ = remove_dir_all_if_exists(&layout.staging());
        let _ = remove_file_if_exists(&layout.health_file());
        return Ok(());
    }
    let staged_app = staged_app_dir(layout, &journal.to);
    let staged_present = update_directory_present(layout, &staged_app)?;
    let next = match (current_present, previous_present, staged_present) {
        (false, true, _) => {
            rename_retry(&previous, &current, &crate::download::ThreadSleeper)?;
            State::Staged
        }
        (true, true, false) => {
            let manifest = load_manifest(layout, &journal.to)?;
            verify_tree(&current, &manifest)?;
            State::Swapped
        }
        (true, false, true) => State::Staged,
        _ => return Err(UpdateError::Journal("ambiguous interrupted update")),
    };
    journal.state = next;
    journal.starts = 0;
    journal.updated = now;
    journal.write(layout)?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Swapped and the new version confirmed itself.
    Applied { version: String },
    /// Rolled back to the old version (reason for the log).
    RolledBack {
        version: String,
        reason: &'static str,
    },
    /// The app that spawned the helper did not exit in time; nothing was changed.
    ParentStillRunning,
    /// An exam started meanwhile: nothing was changed, the old app was started again.
    RefusedLocked,
    /// No pending update.
    Nothing,
}

pub struct Services<'a> {
    pub launcher: &'a dyn Launcher,
    pub waiter: &'a dyn ParentWaiter,
    pub activity: &'a dyn ExamActivity,
    pub sleeper: &'a dyn Sleeper,
}

fn restore_after_failed_swap(layout: &Layout, sleeper: &dyn Sleeper) {
    // `previous` exists and `current` does not: put the old version back.
    if layout.previous().exists() && !layout.current().exists() {
        let _ = rename_retry(&layout.previous(), &layout.current(), sleeper);
    }
}

/// `current` -> `previous`, staged `app` -> `current`. On failure of the second rename the first is undone.
pub fn swap(layout: &Layout, to: &str, sleeper: &dyn Sleeper) -> Result<()> {
    if !crate::paths::valid_version_component(to) {
        return Err(UpdateError::Journal("invalid version directory"));
    }
    let (current, previous) = (layout.current(), layout.previous());
    let staged_app = staged_app_dir(layout, to);
    if !update_directory_present(layout, &current)?
        || !update_directory_present(layout, &staged_app)?
    {
        return Err(UpdateError::Journal("update source directory is missing"));
    }
    update_directory_present(layout, &previous)?;
    remove_dir_all_if_exists(&previous)?;
    rename_retry(&current, &previous, sleeper)?;
    if let Err(error) = rename_retry(&staged_app, &current, sleeper) {
        restore_after_failed_swap(layout, sleeper);
        return Err(error.into());
    }
    Ok(())
}

/// `current` (the failed new version) is thrown away and `previous` comes back.
pub fn swap_back(layout: &Layout, sleeper: &dyn Sleeper) -> Result<()> {
    let current = layout.current();
    let previous = layout.previous();
    if !update_directory_present(layout, &previous)? {
        return Err(UpdateError::Journal("nothing to roll back to"));
    }
    if !crate::fsutil::single_file_present(&previous.join(MAIN_EXE))? {
        return Err(UpdateError::Journal("rollback source has no application"));
    }
    let current_present = update_directory_present(layout, &current)?;
    let failed = layout.root().join("failed");
    update_directory_present(layout, &failed)?;
    if current_present {
        remove_dir_all_if_exists(&failed)?;
        rename_retry(&current, &failed, sleeper)?;
        if let Err(error) = rename_retry(&previous, &current, sleeper) {
            let _ = rename_retry(&failed, &current, sleeper);
            return Err(error.into());
        }
        let _ = remove_dir_all_if_exists(&failed);
    } else {
        rename_retry(&previous, &current, sleeper)?;
    }
    Ok(())
}

fn bound_swapped_journal(layout: &Layout, expected: &Journal) -> Result<Journal> {
    let current =
        Journal::load(layout)?.ok_or(UpdateError::Journal("update journal disappeared"))?;
    if current.from != expected.from
        || current.to != expected.to
        || !matches!(current.state, State::Swapped | State::Confirmed)
    {
        return Err(UpdateError::Journal("update journal authority changed"));
    }
    Ok(current)
}

fn roll_back(
    layout: &Layout,
    services: &Services<'_>,
    mut journal: Journal,
    reason: &'static str,
    child: Option<&mut Box<dyn AppProcess>>,
    now: u64,
) -> Result<Outcome> {
    let operation = services.launcher.operation_guard(layout)?;
    if services.activity.context().may_install().is_err() {
        return Ok(Outcome::RefusedLocked);
    }
    journal = bound_swapped_journal(layout, &journal)?;
    if journal.state == State::Confirmed {
        return Ok(Outcome::Applied {
            version: journal.to,
        });
    }
    let child_was_stopped = child.is_some();
    if let Some(child) = child
        && !child.kill()
    {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "updated application termination was not confirmed",
        )
        .into());
    }
    let exclusion = services.launcher.exclude_app()?;
    if services.activity.context().may_install().is_err() {
        return Ok(Outcome::RefusedLocked);
    }
    journal = bound_swapped_journal(layout, &journal)?;
    if journal.state == State::Confirmed {
        drop((exclusion, operation));
        if child_was_stopped {
            services.launcher.start_app(&layout.main_exe(), &[])?;
        }
        return Ok(Outcome::Applied {
            version: journal.to,
        });
    }
    journal.state = State::RollingBack;
    journal.updated = now;
    journal.reason = Some(reason.to_owned());
    journal.write(layout)?;
    swap_back(layout, services.sleeper)?;
    cache::add_rejected(&layout.update_state(), &journal.to);
    crate::install::record_updated_version(layout, &journal.from, now)?;
    journal.state = State::RolledBack;
    journal.updated = now;
    journal.reason = Some(reason.to_owned());
    journal.write(layout)?;
    let _ = remove_dir_all_if_exists(&layout.staging());
    let _ = remove_file_if_exists(&layout.health_file());
    drop((exclusion, operation));
    let _ = services
        .launcher
        .start_app(&layout.main_exe(), &["--after-rollback"]);
    Ok(Outcome::RolledBack {
        version: journal.to,
        reason,
    })
}

/// Nothing was changed: forget the pending update (the staged files stay for a later try) and start the installed
/// version again, which must not find a "the updater is busy" journal.
fn abandon(
    layout: &Layout,
    services: &Services<'_>,
    guards: (Box<dyn UpdateGuard>, Box<dyn UpdateGuard>),
) {
    let _ = remove_file_if_exists(&layout.journal());
    drop(guards);
    let _ = services.launcher.start_app(&layout.main_exe(), &[]);
}

/// The helper process: swap, start the new version, wait for its health confirmation, roll back when it does not come.
pub fn run_apply(
    layout: &Layout,
    services: &Services<'_>,
    wait_pid: u32,
    now: &dyn Fn() -> u64,
) -> Result<Outcome> {
    Journal::load(layout)?;
    if wait_pid != 0 && !services.waiter.wait_exit(wait_pid, PARENT_EXIT_TIMEOUT) {
        return Ok(Outcome::ParentStillRunning);
    }
    let operation = services.launcher.operation_guard(layout)?;
    let exclusion = services.launcher.exclude_app()?;
    let guards = (exclusion, operation);
    if services.activity.context().may_install().is_err() {
        if Journal::read(layout).is_some_and(|journal| journal.state == State::Staged) {
            abandon(layout, services, guards);
        }
        return Ok(Outcome::RefusedLocked);
    }
    recover_interrupted(layout, now())?;
    let Some(mut journal) = Journal::load(layout)? else {
        return Ok(Outcome::Nothing);
    };
    if journal.state != State::Staged {
        return Ok(Outcome::Nothing);
    }
    let verified = load_manifest(layout, &journal.to)
        .and_then(|m| verify_tree(&staged_app_dir(layout, &journal.to), &m));
    if let Err(error) = verified {
        let _ = remove_dir_all_if_exists(&layout.staged(&journal.to));
        abandon(layout, services, guards);
        return Err(error);
    }
    if services.activity.context().may_install().is_err() {
        abandon(layout, services, guards);
        return Ok(Outcome::RefusedLocked);
    }
    journal.state = State::Swapping;
    journal.updated = now();
    journal.write(layout)?;
    remove_file_if_exists(&layout.health_file())?;
    swap(layout, &journal.to, services.sleeper)?;
    journal.state = State::Swapped;
    journal.starts = 0;
    journal.updated = now();
    journal.write(layout)?;
    drop(guards);
    let mut child = match services
        .launcher
        .start_app(&layout.main_exe(), &["--first-start", &journal.to])
    {
        Ok(child) => child,
        Err(error)
            if error
                .get_ref()
                .is_some_and(|cause| cause.is::<crate::error::UnconfirmedAppTermination>()) =>
        {
            return Err(error.into());
        }
        Err(_) => {
            return roll_back(
                layout,
                services,
                journal,
                "new version did not start",
                None,
                now(),
            );
        }
    };
    for _ in 0..HEALTH_POLLS {
        let current = bound_swapped_journal(layout, &journal)?;
        let confirmed = current.state == State::Confirmed
            || read_limited(&layout.health_file(), 256)
                .is_ok_and(|b| String::from_utf8_lossy(&b).trim() == journal.to);
        if confirmed {
            if current.state != State::Confirmed
                && let Ok(_operation) = services.launcher.operation_guard(layout)
                && services.activity.context().may_install().is_ok()
            {
                let mut current = bound_swapped_journal(layout, &journal)?;
                if current.state != State::Confirmed {
                    crate::install::record_updated_version(layout, &current.to, now())?;
                    current.state = State::Confirmed;
                    current.updated = now();
                    current.write(layout)?;
                }
            }
            return Ok(Outcome::Applied {
                version: journal.to,
            });
        }
        if child.has_exited() {
            return roll_back(
                layout,
                services,
                journal,
                "new version exited before confirming",
                Some(&mut child),
                now(),
            );
        }
        services.sleeper.sleep(HEALTH_POLL);
    }
    roll_back(
        layout,
        services,
        journal,
        "no health confirmation in time",
        Some(&mut child),
        now(),
    )
}

/// The helper in rollback mode (the app asked for it after too many unconfirmed starts).
pub fn run_rollback(
    layout: &Layout,
    services: &Services<'_>,
    wait_pid: u32,
    now: &dyn Fn() -> u64,
) -> Result<Outcome> {
    let Some(journal) = Journal::load(layout)? else {
        return Ok(Outcome::Nothing);
    };
    if journal.state != State::Swapped {
        return Ok(Outcome::Nothing);
    }
    if wait_pid != 0 && !services.waiter.wait_exit(wait_pid, PARENT_EXIT_TIMEOUT) {
        return Ok(Outcome::ParentStillRunning);
    }
    roll_back(
        layout,
        services,
        journal,
        "new version failed to confirm in repeated starts",
        None,
        now(),
    )
}

pub fn run_recovery(
    layout: &Layout,
    services: &Services<'_>,
    wait_pid: u32,
    now: &dyn Fn() -> u64,
) -> Result<Outcome> {
    let Some(journal) = Journal::load(layout)? else {
        return Ok(Outcome::Nothing);
    };
    if !matches!(
        journal.state,
        State::Staged | State::Swapping | State::RollingBack
    ) {
        return Ok(Outcome::Nothing);
    }
    if wait_pid != 0 && !services.waiter.wait_exit(wait_pid, PARENT_EXIT_TIMEOUT) {
        return Ok(Outcome::ParentStillRunning);
    }
    let operation = services.launcher.operation_guard(layout)?;
    let exclusion = services.launcher.exclude_app()?;
    if services.activity.context().may_install().is_err() {
        return Ok(Outcome::RefusedLocked);
    }
    let current =
        Journal::load(layout)?.ok_or(UpdateError::Journal("recovery journal disappeared"))?;
    if current.from != journal.from
        || current.to != journal.to
        || !matches!(
            current.state,
            State::Staged | State::Swapping | State::RollingBack
        )
    {
        return Err(UpdateError::Journal("recovery journal authority changed"));
    }
    if current.state == State::Staged && now().saturating_sub(current.updated) < BUSY_SECONDS {
        return Err(UpdateError::Journal("staged update is still busy"));
    }
    recover_interrupted(layout, now())?;
    let recovered =
        Journal::load(layout)?.ok_or(UpdateError::Journal("recovery journal disappeared"))?;
    if recovered.state == State::Staged {
        if !update_directory_present(layout, &layout.current())?
            || !crate::fsutil::single_file_present(&layout.main_exe())?
        {
            return Err(UpdateError::Journal(
                "staged recovery has no current application",
            ));
        }
        remove_file_if_exists(&layout.journal())?;
    }
    drop((exclusion, operation));
    if recovered.state == State::Swapped {
        services
            .launcher
            .start_app(&layout.main_exe(), &["--first-start", &recovered.to])?;
    } else if recovered.state == State::Staged {
        services
            .launcher
            .start_app(&layout.main_exe(), &["--after-recovery"])?;
    } else if recovered.state == State::RolledBack {
        services
            .launcher
            .start_app(&layout.main_exe(), &["--after-rollback"])?;
    } else {
        return Err(UpdateError::Journal("unexpected recovered update state"));
    }
    Ok(Outcome::Nothing)
}

pub fn current_unix() -> u64 {
    unix_now()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::download::mock::NoSleep;
    use crate::extract::{Expected, Source, extract};
    use crate::paths::test_layout;
    use crate::testutil::TempDir;
    use std::cell::{Cell, RefCell};
    use std::io::Cursor;
    use std::rc::Rc;

    struct Fx {
        _t: TempDir,
        layout: Layout,
    }

    /// An installed 1.0.0 with `current\` and a staged 1.1.0.
    fn fixture() -> Fx {
        let t = TempDir::new("apply");
        let layout = test_layout(t.path());
        fs::create_dir_all(layout.current()).unwrap();
        fs::write(layout.main_exe(), b"old shell").unwrap();
        fs::write(layout.current().join(WATCHDOG_EXE), b"old dog").unwrap();
        stage_version(&layout, "1.1.0");
        Fx { _t: t, layout }
    }

    fn stage_version(layout: &Layout, v: &str) {
        let bytes = crate::extract::fixtures::nupkg(
            v,
            &[
                (
                    "lib/app/FairPlay.Shell.exe",
                    format!("new shell {v}").as_bytes(),
                ),
                ("lib/app/FairPlay.Watchdog.exe", b"new dog"),
            ],
        );
        let app = staged_app_dir(layout, v);
        let manifest = extract(
            Cursor::new(bytes),
            Source::Nupkg,
            &Expected {
                version: v,
                main_exe: MAIN_EXE,
            },
            &app,
        )
        .unwrap();
        write_atomic(
            &layout.staged(v).join("manifest.json"),
            &serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
    }

    struct Free;
    impl ExamActivity for Free {
        fn context(&self) -> UpdateContext {
            UpdateContext {
                installed: true,
                ..Default::default()
            }
        }
    }
    struct Busy(UpdateContext);
    impl ExamActivity for Busy {
        fn context(&self) -> UpdateContext {
            self.0
        }
    }

    struct Gone;
    impl ParentWaiter for Gone {
        fn wait_exit(&self, _: u32, _: Duration) -> bool {
            true
        }
    }
    struct Stuck;
    impl ParentWaiter for Stuck {
        fn wait_exit(&self, _: u32, _: Duration) -> bool {
            false
        }
    }

    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Behavior {
        Confirms,
        ConfirmsThenBusy,
        Silent,
        Dies,
        WontStart,
        FailedStartUnkillable,
        Unkillable,
    }

    struct FakeProc {
        exited: Rc<Cell<bool>>,
        killed: Rc<Cell<bool>>,
        dies: bool,
        kill_succeeds: bool,
        operation_held: Rc<Cell<bool>>,
    }
    impl AppProcess for FakeProc {
        fn has_exited(&mut self) -> bool {
            self.dies || self.exited.get()
        }
        fn kill(&mut self) -> bool {
            assert!(self.operation_held.get());
            self.killed.set(true);
            self.kill_succeeds
        }
    }

    struct FakeLauncher {
        layout: Layout,
        behavior: Behavior,
        started: RefCell<Vec<(String, Vec<String>)>>,
        helpers: RefCell<Vec<Vec<String>>>,
        killed: Rc<Cell<bool>>,
        operation_held: Rc<Cell<bool>>,
        exclusion_held: Rc<Cell<bool>>,
        refuse_exclusion: Cell<bool>,
        refuse_operation: Cell<bool>,
    }
    impl FakeLauncher {
        fn new(layout: &Layout, behavior: Behavior) -> Self {
            Self {
                layout: layout.clone(),
                behavior,
                started: Default::default(),
                helpers: Default::default(),
                killed: Default::default(),
                operation_held: Default::default(),
                exclusion_held: Default::default(),
                refuse_exclusion: Default::default(),
                refuse_operation: Default::default(),
            }
        }
    }
    struct FakeGuard(Option<Rc<Cell<bool>>>);
    impl Drop for FakeGuard {
        fn drop(&mut self) {
            if let Some(held) = &self.0 {
                assert!(held.replace(false));
            }
        }
    }
    impl UpdateGuard for FakeGuard {}

    impl Launcher for FakeLauncher {
        fn operation_guard(&self, _: &Layout) -> io::Result<Box<dyn UpdateGuard>> {
            if self.refuse_operation.get() || self.operation_held.replace(true) {
                return Err(io::Error::from(io::ErrorKind::WouldBlock));
            }
            Ok(Box::new(FakeGuard(Some(self.operation_held.clone()))))
        }
        fn exclude_app(&self) -> io::Result<Box<dyn UpdateGuard>> {
            assert!(self.operation_held.get());
            if self.refuse_exclusion.get() || self.exclusion_held.replace(true) {
                return Err(io::Error::from(io::ErrorKind::WouldBlock));
            }
            Ok(Box::new(FakeGuard(Some(self.exclusion_held.clone()))))
        }
        fn start_app(&self, exe: &Path, args: &[&str]) -> io::Result<Box<dyn AppProcess>> {
            assert!(!self.operation_held.get() && !self.exclusion_held.get());
            let content = fs::read_to_string(exe).unwrap_or_default();
            self.started
                .borrow_mut()
                .push((content, args.iter().map(|s| s.to_string()).collect()));
            if self.behavior == Behavior::FailedStartUnkillable
                && args.first() == Some(&"--first-start")
            {
                return Err(crate::error::failed_launch(
                    io::Error::other("resume failed"),
                    || false,
                ));
            }
            if self.behavior == Behavior::WontStart && args.first() == Some(&"--first-start") {
                return Err(io::Error::other("cannot start"));
            }
            if matches!(
                self.behavior,
                Behavior::Confirms | Behavior::ConfirmsThenBusy
            ) && args.first() == Some(&"--first-start")
            {
                // the new app confirms through the real API, like the shell would
                confirm_healthy(&self.layout, args[1], 1000).unwrap();
                self.refuse_operation
                    .set(self.behavior == Behavior::ConfirmsThenBusy);
            }
            Ok(Box::new(FakeProc {
                exited: Rc::new(Cell::new(false)),
                killed: self.killed.clone(),
                dies: self.behavior == Behavior::Dies && args.first() == Some(&"--first-start"),
                kill_succeeds: self.behavior != Behavior::Unkillable,
                operation_held: self.operation_held.clone(),
            }))
        }
        fn spawn_helper(&self, exe: &Path, args: &[String]) -> io::Result<()> {
            assert!(exe.starts_with(self.layout.helper_dir()));
            self.helpers.borrow_mut().push(args.to_vec());
            Ok(())
        }
    }

    fn services<'a>(
        l: &'a FakeLauncher,
        w: &'a dyn ParentWaiter,
        a: &'a dyn ExamActivity,
    ) -> Services<'a> {
        Services {
            launcher: l,
            waiter: w,
            activity: a,
            sleeper: &NoSleep,
        }
    }

    fn begin(fx: &Fx, activity: &dyn ExamActivity) -> (Result<()>, FakeLauncher) {
        let l = FakeLauncher::new(&fx.layout, Behavior::Confirms);
        let r = begin_apply(&fx.layout, "1.1.0", "1.0.0", activity, &l, 4242, 100);
        (r, l)
    }

    fn read(p: PathBuf) -> String {
        fs::read_to_string(p).unwrap()
    }

    #[derive(Clone, Copy)]
    enum JournalFault {
        Corrupt,
        Missing,
        OtherVersion,
        OtherState,
    }

    fn damage_journal(layout: &Layout, fault: JournalFault) {
        match fault {
            JournalFault::Corrupt => fs::write(layout.journal(), b"broken authority").unwrap(),
            JournalFault::Missing => fs::remove_file(layout.journal()).unwrap(),
            JournalFault::OtherVersion => Journal::at(State::Swapped, "9.0.0", "9.1.0", 300)
                .write(layout)
                .unwrap(),
            JournalFault::OtherState => Journal::at(State::RollingBack, "1.0.0", "1.1.0", 300)
                .write(layout)
                .unwrap(),
        }
    }

    struct FaultLauncher {
        layout: Layout,
        fault: JournalFault,
        on_exit: bool,
    }
    struct FaultProcess {
        layout: Layout,
        fault: JournalFault,
        on_exit: bool,
    }
    impl AppProcess for FaultProcess {
        fn has_exited(&mut self) -> bool {
            if self.on_exit {
                damage_journal(&self.layout, self.fault);
            }
            true
        }
        fn kill(&mut self) -> bool {
            panic!("damaged journal must not authorize rollback");
        }
    }
    impl Launcher for FaultLauncher {
        fn operation_guard(&self, _: &Layout) -> io::Result<Box<dyn UpdateGuard>> {
            Ok(Box::new(FakeGuard(None)))
        }
        fn exclude_app(&self) -> io::Result<Box<dyn UpdateGuard>> {
            Ok(Box::new(FakeGuard(None)))
        }
        fn start_app(&self, _: &Path, _: &[&str]) -> io::Result<Box<dyn AppProcess>> {
            if !self.on_exit {
                fs::write(self.layout.health_file(), b"1.1.0").unwrap();
                damage_journal(&self.layout, self.fault);
            }
            Ok(Box::new(FaultProcess {
                layout: self.layout.clone(),
                fault: self.fault,
                on_exit: self.on_exit,
            }))
        }
        fn spawn_helper(&self, _: &Path, _: &[String]) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn health_and_child_exit_never_erase_damaged_or_replaced_journal_authority() {
        for on_exit in [false, true] {
            for fault in [
                JournalFault::Corrupt,
                JournalFault::Missing,
                JournalFault::OtherVersion,
                JournalFault::OtherState,
            ] {
                let fx = fixture();
                begin(&fx, &Free).0.unwrap();
                let launcher = FaultLauncher {
                    layout: fx.layout.clone(),
                    fault,
                    on_exit,
                };
                let services = Services {
                    launcher: &launcher,
                    waiter: &Gone,
                    activity: &Free,
                    sleeper: &NoSleep,
                };
                assert!(run_apply(&fx.layout, &services, 0, &|| 200).is_err());
                assert_eq!(read(fx.layout.previous().join(MAIN_EXE)), "old shell");
                assert_eq!(read(fx.layout.main_exe()), "new shell 1.1.0");
                assert!(fx.layout.staging().exists());
                match fault {
                    JournalFault::Corrupt => {
                        assert_eq!(fs::read(fx.layout.journal()).unwrap(), b"broken authority")
                    }
                    JournalFault::Missing => assert!(!fx.layout.journal().exists()),
                    JournalFault::OtherVersion => {
                        assert_eq!(Journal::load(&fx.layout).unwrap().unwrap().to, "9.1.0")
                    }
                    JournalFault::OtherState => assert_eq!(
                        Journal::load(&fx.layout).unwrap().unwrap().state,
                        State::RollingBack
                    ),
                }
            }
        }
    }

    #[test]
    fn confirmation_racing_child_termination_keeps_new_version_and_relaunches_it() {
        struct ConfirmsOnKill(Layout);
        impl AppProcess for ConfirmsOnKill {
            fn has_exited(&mut self) -> bool {
                false
            }
            fn kill(&mut self) -> bool {
                confirm_healthy(&self.0, "1.1.0", 300).unwrap();
                true
            }
        }
        let fx = fixture();
        swap(&fx.layout, "1.1.0", &NoSleep).unwrap();
        let journal = Journal::at(State::Swapped, "1.0.0", "1.1.0", 200);
        journal.write(&fx.layout).unwrap();
        let launcher = FakeLauncher::new(&fx.layout, Behavior::Silent);
        let mut child: Box<dyn AppProcess> = Box::new(ConfirmsOnKill(fx.layout.clone()));
        assert_eq!(
            roll_back(
                &fx.layout,
                &services(&launcher, &Gone, &Free),
                journal,
                "timeout",
                Some(&mut child),
                300
            )
            .unwrap(),
            Outcome::Applied {
                version: "1.1.0".into()
            }
        );
        assert_eq!(read(fx.layout.main_exe()), "new shell 1.1.0");
        assert_eq!(
            Journal::load(&fx.layout).unwrap().unwrap().state,
            State::Confirmed
        );
        assert_eq!(launcher.started.borrow().len(), 1);
        assert!(launcher.started.borrow()[0].1.is_empty());
        assert!(cache::read_rejected(&fx.layout.update_state()).is_empty());
    }

    #[test]
    fn uncleared_health_marker_refuses_swap_and_preserves_recovery_evidence() {
        let fx = fixture();
        begin(&fx, &Free).0.unwrap();
        fs::create_dir_all(fx.layout.health_file()).unwrap();
        let launcher = FakeLauncher::new(&fx.layout, Behavior::Confirms);
        assert!(run_apply(&fx.layout, &services(&launcher, &Gone, &Free), 0, &|| 200).is_err());
        assert_eq!(read(fx.layout.main_exe()), "old shell");
        assert_eq!(
            Journal::load(&fx.layout).unwrap().unwrap().state,
            State::Swapping
        );
        assert!(fx.layout.health_file().is_dir());
        assert!(launcher.started.borrow().is_empty());
    }

    #[test]
    fn journal_directory_is_present_and_blocks_startup() {
        let fx = fixture();
        fs::create_dir_all(fx.layout.journal()).unwrap();
        assert!(Journal::load(&fx.layout).is_err());
        assert_eq!(
            startup_check(&fx.layout, "1.0.0", 200),
            StartupAction::UpdaterBusy
        );
        assert!(fx.layout.journal().is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn live_and_dangling_journal_links_are_not_absent_authority() {
        use std::os::unix::fs::symlink;
        let fx = fixture();
        let outside = fx.layout.root().join("other-journal");
        symlink(&outside, fx.layout.journal()).unwrap();
        for live in [false, true] {
            if live {
                fs::write(
                    &outside,
                    serde_json::to_vec(&Journal::at(State::Swapped, "1.0.0", "1.1.0", 100))
                        .unwrap(),
                )
                .unwrap();
            }
            assert!(Journal::load(&fx.layout).is_err());
            assert_eq!(
                startup_check(&fx.layout, "1.0.0", 200),
                StartupAction::UpdaterBusy
            );
            assert!(
                fs::symlink_metadata(fx.layout.journal())
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn concurrent_journal_reads_allow_atomic_health_and_startup_replacements() {
        let fx = fixture();
        Journal::at(State::Swapped, "1.0.0", "1.1.0", 100)
            .write(&fx.layout)
            .unwrap();
        let layout = fx.layout.clone();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let reader_barrier = barrier.clone();
        let reader = std::thread::spawn(move || {
            reader_barrier.wait();
            for _ in 0..200 {
                let journal = Journal::load(&layout).unwrap().unwrap();
                assert_eq!(journal.to, "1.1.0");
                assert!(matches!(journal.state, State::Swapped | State::Confirmed));
            }
        });
        barrier.wait();
        for starts in 0..100 {
            let mut journal =
                Journal::at(State::Swapped, "1.0.0", "1.1.0", 100 + u64::from(starts));
            journal.starts = starts;
            journal.write(&fx.layout).unwrap();
        }
        confirm_healthy(&fx.layout, "1.1.0", 300).unwrap();
        reader.join().unwrap();
        assert_eq!(
            Journal::load(&fx.layout).unwrap().unwrap().state,
            State::Confirmed
        );
    }

    #[cfg(windows)]
    #[test]
    fn journal_junction_is_not_followed_or_treated_as_absent() {
        let fx = fixture();
        let outside = fx.layout.root().join("other-journal");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("evidence"), b"preserve").unwrap();
        let result = std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(fx.layout.journal())
            .arg(&outside)
            .output()
            .unwrap();
        assert!(result.status.success());
        assert!(Journal::load(&fx.layout).is_err());
        fs::remove_file(outside.join("evidence")).unwrap();
        fs::remove_dir(&outside).unwrap();
        assert!(Journal::load(&fx.layout).is_err());
        assert_eq!(
            startup_check(&fx.layout, "1.0.0", 200),
            StartupAction::UpdaterBusy
        );
        fs::remove_dir(fx.layout.journal()).unwrap();
    }

    struct BecomesLocked(Cell<bool>);

    impl ExamActivity for BecomesLocked {
        fn context(&self) -> UpdateContext {
            UpdateContext {
                installed: true,
                locked: self.0.replace(true),
                ..Default::default()
            }
        }
    }

    #[test]
    fn begin_rechecks_lock_after_preparing_helper() {
        let fx = fixture();
        let (result, launcher) = begin(&fx, &BecomesLocked(Cell::new(false)));
        assert!(matches!(result, Err(UpdateError::Refused(_))));
        assert!(launcher.helpers.borrow().is_empty());
        assert!(Journal::load(&fx.layout).unwrap().is_none());
        assert_eq!(read(fx.layout.main_exe()), "old shell");
    }

    #[test]
    fn helper_rechecks_lock_after_verifying_files_before_swap() {
        let fx = fixture();
        begin(&fx, &Free).0.unwrap();
        let launcher = FakeLauncher::new(&fx.layout, Behavior::Confirms);
        let activity = BecomesLocked(Cell::new(false));
        let outcome = run_apply(
            &fx.layout,
            &services(&launcher, &Gone, &activity),
            4242,
            &|| 200,
        )
        .unwrap();
        assert_eq!(outcome, Outcome::RefusedLocked);
        assert_eq!(read(fx.layout.main_exe()), "old shell");
        assert!(!fx.layout.previous().exists());
        assert!(Journal::load(&fx.layout).unwrap().is_none());
        assert!(
            launcher
                .started
                .borrow()
                .iter()
                .all(|(_, args)| args.is_empty())
        );
    }

    #[cfg(windows)]
    #[test]
    fn startup_cannot_recover_a_swap_while_an_operation_still_owns_the_gate() {
        let fx = fixture();
        Journal::at(State::Swapping, "1.0.0", "1.1.0", 1)
            .write(&fx.layout)
            .unwrap();
        fs::rename(fx.layout.current(), fx.layout.previous()).unwrap();
        let gate = fp_windows::lock_marker::OperationGuard::acquire(&fx.layout.data_dir()).unwrap();
        assert_eq!(
            startup_check(&fx.layout, "1.0.0", 1000),
            StartupAction::UpdaterBusy
        );
        assert!(!fx.layout.current().exists());
        assert_eq!(Journal::read(&fx.layout).unwrap().state, State::Swapping);
        drop(gate);
        assert_eq!(
            startup_check(&fx.layout, "1.0.0", 1000),
            StartupAction::RecoveryRequired
        );
        assert!(!fx.layout.current().exists());
    }

    #[test]
    fn interrupted_recovery_waits_for_exit_and_lock_release_then_relaunches_consistently() {
        let fx = fixture();
        Journal::at(State::Swapping, "1.0.0", "1.1.0", 1)
            .write(&fx.layout)
            .unwrap();
        fs::rename(fx.layout.current(), fx.layout.previous()).unwrap();
        let launcher = FakeLauncher::new(&fx.layout, Behavior::Confirms);
        assert_eq!(
            run_recovery(&fx.layout, &services(&launcher, &Stuck, &Free), 42, &|| {
                1000
            })
            .unwrap(),
            Outcome::ParentStillRunning
        );
        assert!(!fx.layout.current().exists());
        let busy = Busy(UpdateContext {
            installed: true,
            locked: true,
            ..Default::default()
        });
        assert_eq!(
            run_recovery(&fx.layout, &services(&launcher, &Gone, &busy), 42, &|| 1000).unwrap(),
            Outcome::RefusedLocked
        );
        assert!(!fx.layout.current().exists());
        begin_recovery(&fx.layout, &launcher, 42).unwrap();
        assert_eq!(
            launcher.helpers.borrow()[0],
            ["--recover-update", "--wait-pid", "42"]
        );
        assert_eq!(
            run_recovery(&fx.layout, &services(&launcher, &Gone, &Free), 42, &|| 1000).unwrap(),
            Outcome::Nothing
        );
        assert_eq!(read(fx.layout.main_exe()), "old shell");
        assert!(Journal::load(&fx.layout).unwrap().is_none());
        assert_eq!(launcher.started.borrow()[0].1, ["--after-recovery"]);
    }

    #[test]
    fn stale_staged_recovery_relaunches_current_and_allows_a_later_update() {
        let fx = fixture();
        let journal = Journal::at(State::Staged, "1.0.0", "1.1.0", 1);
        journal.write(&fx.layout).unwrap();
        let manifest = fs::read(fx.layout.staged("1.1.0").join("manifest.json")).unwrap();
        let launcher = FakeLauncher::new(&fx.layout, Behavior::Silent);
        assert_eq!(
            startup_check(&fx.layout, "1.0.0", 1000),
            StartupAction::RecoveryRequired
        );
        begin_recovery(&fx.layout, &launcher, 42).unwrap();
        assert_eq!(
            launcher.helpers.borrow()[0],
            ["--recover-update", "--wait-pid", "42"]
        );
        launcher.refuse_exclusion.set(true);
        assert!(
            run_recovery(&fx.layout, &services(&launcher, &Gone, &Free), 42, &|| 1000).is_err()
        );
        assert_eq!(Journal::load(&fx.layout).unwrap(), Some(journal));
        launcher.refuse_exclusion.set(false);
        assert_eq!(
            run_recovery(&fx.layout, &services(&launcher, &Gone, &Free), 42, &|| 1000).unwrap(),
            Outcome::Nothing
        );
        assert!(Journal::load(&fx.layout).unwrap().is_none());
        assert_eq!(read(fx.layout.main_exe()), "old shell");
        assert_eq!(
            fs::read(fx.layout.staged("1.1.0").join("manifest.json")).unwrap(),
            manifest
        );
        assert_eq!(launcher.started.borrow()[0].1, ["--after-recovery"]);
        assert_eq!(
            startup_check(&fx.layout, "1.0.0", 1001),
            StartupAction::Proceed
        );
        begin_apply(&fx.layout, "1.1.0", "1.0.0", &Free, &launcher, 42, 1001).unwrap();
    }

    #[test]
    fn staged_recovery_rechecks_freshness_after_waiting_and_preserves_missing_current() {
        struct RefreshDuringWait<'a>(&'a Layout);
        impl ParentWaiter for RefreshDuringWait<'_> {
            fn wait_exit(&self, _: u32, _: Duration) -> bool {
                Journal::at(State::Staged, "1.0.0", "1.1.0", 1000)
                    .write(self.0)
                    .unwrap();
                true
            }
        }
        let fx = fixture();
        let launcher = FakeLauncher::new(&fx.layout, Behavior::Silent);
        for updated in [900, 1000, 2000] {
            let journal = Journal::at(State::Staged, "1.0.0", "1.1.0", updated);
            journal.write(&fx.layout).unwrap();
            assert!(
                run_recovery(&fx.layout, &services(&launcher, &Gone, &Free), 42, &|| 1000).is_err()
            );
            assert_eq!(Journal::load(&fx.layout).unwrap(), Some(journal));
        }
        Journal::at(State::Staged, "1.0.0", "1.1.0", 1)
            .write(&fx.layout)
            .unwrap();
        assert!(
            run_recovery(
                &fx.layout,
                &services(&launcher, &RefreshDuringWait(&fx.layout), &Free),
                42,
                &|| 1000,
            )
            .is_err()
        );
        assert_eq!(Journal::load(&fx.layout).unwrap().unwrap().updated, 1000);
        let stale = Journal::at(State::Staged, "1.0.0", "1.1.0", 1);
        stale.write(&fx.layout).unwrap();
        fs::remove_file(fx.layout.main_exe()).unwrap();
        assert!(
            run_recovery(&fx.layout, &services(&launcher, &Gone, &Free), 42, &|| 1000).is_err()
        );
        assert_eq!(Journal::load(&fx.layout).unwrap(), Some(stale));
        assert!(launcher.started.borrow().is_empty());
        assert!(fx.layout.staged("1.1.0").join("manifest.json").exists());
    }

    #[test]
    fn interrupted_swap_without_current_executable_retains_recovery_evidence() {
        for previous_moved in [false, true] {
            let fx = fixture();
            fs::remove_file(fx.layout.main_exe()).unwrap();
            if previous_moved {
                fs::rename(fx.layout.current(), fx.layout.previous()).unwrap();
            }
            Journal::at(State::Swapping, "1.0.0", "1.1.0", 1)
                .write(&fx.layout)
                .unwrap();
            let manifest = fs::read(fx.layout.staged("1.1.0").join("manifest.json")).unwrap();
            let launcher = FakeLauncher::new(&fx.layout, Behavior::Silent);
            assert!(matches!(
                run_recovery(&fx.layout, &services(&launcher, &Gone, &Free), 42, &|| 1000),
                Err(UpdateError::Journal(
                    "staged recovery has no current application"
                ))
            ));
            let retained = Journal::load(&fx.layout).unwrap().unwrap();
            assert_eq!(retained.state, State::Staged);
            assert_eq!(retained.from, "1.0.0");
            assert_eq!(retained.to, "1.1.0");
            assert_eq!(
                fs::read(fx.layout.staged("1.1.0").join("manifest.json")).unwrap(),
                manifest
            );
            assert!(fx.layout.current().is_dir());
            assert!(launcher.started.borrow().is_empty());
            assert_eq!(
                startup_check(&fx.layout, "1.0.0", 1200),
                StartupAction::RecoveryRequired
            );
            assert!(
                run_recovery(&fx.layout, &services(&launcher, &Gone, &Free), 42, &|| 1200,)
                    .is_err()
            );
            assert_eq!(Journal::load(&fx.layout).unwrap(), Some(retained));
        }
    }

    #[test]
    fn interrupted_recovery_refuses_live_marker_and_retains_unconfirmed_new_version() {
        let fx = fixture();
        Journal::at(State::Swapping, "1.0.0", "1.1.0", 1)
            .write(&fx.layout)
            .unwrap();
        let launcher = FakeLauncher::new(&fx.layout, Behavior::Silent);
        fs::create_dir_all(fx.layout.data_dir()).unwrap();
        fs::write(
            fx.layout.data_dir().join(crate::paths::ACTIVE_EXAM_MARKER),
            b"protected marker",
        )
        .unwrap();
        assert!(begin_recovery(&fx.layout, &launcher, 42).is_err());
        assert!(launcher.helpers.borrow().is_empty());
        fs::remove_file(fx.layout.data_dir().join(crate::paths::ACTIVE_EXAM_MARKER)).unwrap();
        fs::rename(fx.layout.current(), fx.layout.previous()).unwrap();
        fs::rename(staged_app_dir(&fx.layout, "1.1.0"), fx.layout.current()).unwrap();
        assert_eq!(
            run_recovery(&fx.layout, &services(&launcher, &Gone, &Free), 42, &|| 1000).unwrap(),
            Outcome::Nothing
        );
        assert_eq!(Journal::read(&fx.layout).unwrap().state, State::Swapped);
        assert_eq!(launcher.started.borrow()[0].1, ["--first-start", "1.1.0"]);
        assert!(fx.layout.previous().exists());
    }

    #[test]
    fn corrupt_and_traversing_journals_block_startup_and_helpers_without_mutation() {
        let fx = fixture();
        let l = FakeLauncher::new(&fx.layout, Behavior::Confirms);
        let external = fx.layout.root().join("outside");
        fs::create_dir_all(&external).unwrap();
        fs::write(external.join("keep"), b"untouched").unwrap();
        for bytes in [
            b"{broken".to_vec(),
            serde_json::to_vec(&Journal {
                state: State::Staged,
                from: "1.0.0".into(),
                to: "../outside".into(),
                starts: 0,
                updated: 0,
                reason: None,
            })
            .unwrap(),
        ] {
            fs::write(fx.layout.journal(), &bytes).unwrap();
            assert_eq!(
                startup_check(&fx.layout, "1.0.0", 1000),
                StartupAction::UpdaterBusy
            );
            assert!(run_apply(&fx.layout, &services(&l, &Gone, &Free), 1, &|| 1000).is_err());
            assert!(run_rollback(&fx.layout, &services(&l, &Gone, &Free), 1, &|| 1000).is_err());
            assert!(confirm_healthy(&fx.layout, "1.1.0", 1000).is_err());
            assert!(begin_rollback(&fx.layout, &l, 1).is_err());
            assert!(begin_apply(&fx.layout, "1.1.0", "1.0.0", &Free, &l, 1, 1000).is_err());
            assert_eq!(fs::read(fx.layout.journal()).unwrap(), bytes);
            assert_eq!(read(external.join("keep")), "untouched");
            assert_eq!(read(fx.layout.main_exe()), "old shell");
            assert!(l.started.borrow().is_empty());
            assert!(l.helpers.borrow().is_empty());
        }
    }

    #[test]
    fn rollback_refuses_a_new_exam_and_retains_the_swap_evidence() {
        let fx = fixture();
        begin(&fx, &Free).0.unwrap();
        swap(&fx.layout, "1.1.0", &NoSleep).unwrap();
        Journal::at(State::Swapped, "1.0.0", "1.1.0", 200)
            .write(&fx.layout)
            .unwrap();
        let l = FakeLauncher::new(&fx.layout, Behavior::Silent);
        let locked = Busy(UpdateContext {
            installed: true,
            locked: true,
            ..Default::default()
        });
        assert_eq!(
            run_rollback(&fx.layout, &services(&l, &Gone, &locked), 1, &|| 300).unwrap(),
            Outcome::RefusedLocked
        );
        assert_eq!(read(fx.layout.main_exe()), "new shell 1.1.0");
        assert_eq!(read(fx.layout.previous().join(MAIN_EXE)), "old shell");
        assert_eq!(Journal::read(&fx.layout).unwrap().state, State::Swapped);
        assert!(l.started.borrow().is_empty());
        assert!(!l.killed.get());
    }

    #[test]
    fn interrupted_recovery_waits_for_the_parent_and_refuses_lock_markers() {
        let fx = fixture();
        Journal::at(State::Swapping, "1.0.0", "1.1.0", 0)
            .write(&fx.layout)
            .unwrap();
        fs::rename(fx.layout.current(), fx.layout.previous()).unwrap();
        let l = FakeLauncher::new(&fx.layout, Behavior::Confirms);
        assert_eq!(
            run_apply(&fx.layout, &services(&l, &Stuck, &Free), 1, &|| 500).unwrap(),
            Outcome::ParentStillRunning
        );
        assert!(!fx.layout.current().exists());
        fs::create_dir_all(fx.layout.data_dir()).unwrap();
        fs::write(
            fx.layout.data_dir().join(crate::paths::LOCK_MARKER),
            b"locked",
        )
        .unwrap();
        let activity = MarkerActivity {
            data_dir: fx.layout.data_dir(),
        };
        assert_eq!(
            run_apply(&fx.layout, &services(&l, &Gone, &activity), 1, &|| 500).unwrap(),
            Outcome::RefusedLocked
        );
        assert_eq!(
            startup_check(&fx.layout, "1.0.0", 500),
            StartupAction::RecoveryRequired
        );
        assert!(!fx.layout.current().exists());
        assert_eq!(read(fx.layout.previous().join(MAIN_EXE)), "old shell");
        assert_eq!(Journal::read(&fx.layout).unwrap().state, State::Swapping);
    }

    #[test]
    fn exhausted_first_start_counter_cannot_wrap_to_a_healthy_attempt() {
        let fx = fixture();
        let mut journal = Journal::at(State::Swapped, "1.0.0", "1.1.0", 0);
        journal.starts = u32::MAX;
        journal.write(&fx.layout).unwrap();
        assert_eq!(
            startup_check(&fx.layout, "1.1.0", 100),
            StartupAction::RollbackNow
        );
        assert_eq!(Journal::read(&fx.layout).unwrap().starts, u32::MAX);
    }

    #[test]
    fn invalid_version_cannot_move_current_or_remove_previous() {
        let fx = fixture();
        fs::create_dir_all(fx.layout.previous()).unwrap();
        fs::write(fx.layout.previous().join("keep"), b"previous").unwrap();
        assert!(swap(&fx.layout, "1.1.0-../../outside", &NoSleep).is_err());
        assert!(load_manifest(&fx.layout, "../outside").is_err());
        assert_eq!(read(fx.layout.main_exe()), "old shell");
        assert_eq!(read(fx.layout.previous().join("keep")), "previous");
    }

    #[test]
    fn active_update_evidence_cannot_be_replaced_by_another_apply_or_rollback_start() {
        let fx = fixture();
        let l = FakeLauncher::new(&fx.layout, Behavior::Confirms);
        fs::create_dir_all(fx.layout.helper_dir()).unwrap();
        fs::write(fx.layout.helper_dir().join("keep"), b"held helper").unwrap();
        for state in [State::Staged, State::Swapping, State::Swapped] {
            Journal::at(state, "1.0.0", "1.1.0", 1000)
                .write(&fx.layout)
                .unwrap();
            assert!(begin_apply(&fx.layout, "1.1.0", "1.0.0", &Free, &l, 1, 1001).is_err());
            if state != State::Swapped {
                assert!(begin_rollback(&fx.layout, &l, 1).is_err());
            }
            assert_eq!(read(fx.layout.helper_dir().join("keep")), "held helper");
            assert_eq!(Journal::read(&fx.layout).unwrap().state, state);
        }
        fs::remove_file(fx.layout.journal()).unwrap();
        assert!(begin_rollback(&fx.layout, &l, 1).is_err());
        assert_eq!(read(fx.layout.helper_dir().join("keep")), "held helper");
        assert!(l.helpers.borrow().is_empty());
    }

    #[test]
    fn begin_apply_journals_copies_the_helper_and_spawns_it() {
        let fx = fixture();
        let (r, l) = begin(&fx, &Free);
        r.unwrap();
        let j = Journal::read(&fx.layout).unwrap();
        assert_eq!(
            (j.state, j.from.as_str(), j.to.as_str()),
            (State::Staged, "1.0.0", "1.1.0")
        );
        assert_eq!(read(fx.layout.helper_dir().join(MAIN_EXE)), "old shell");
        assert_eq!(
            l.helpers.borrow()[0],
            ["--apply-update", "--wait-pid", "4242"]
        );
        // nothing is swapped yet
        assert_eq!(read(fx.layout.main_exe()), "old shell");
    }

    #[test]
    fn begin_apply_is_refused_while_locked_bound_or_previewing() {
        let fx = fixture();
        for ctx in [
            UpdateContext {
                installed: true,
                locked: true,
                ..Default::default()
            },
            UpdateContext {
                installed: true,
                exam_bound: true,
                ..Default::default()
            },
            UpdateContext {
                installed: true,
                device_preview: true,
                ..Default::default()
            },
        ] {
            let (r, l) = begin(&fx, &Busy(ctx));
            assert!(matches!(
                r,
                Err(UpdateError::Refused(fp_core::update::Refusal::Locked))
            ));
            assert!(l.helpers.borrow().is_empty());
        }
        let (r, _) = begin(&fx, &Busy(UpdateContext::default()));
        assert!(matches!(
            r,
            Err(UpdateError::Refused(fp_core::update::Refusal::NotInstalled))
        ));
        assert!(Journal::read(&fx.layout).is_none());
    }

    #[test]
    fn begin_apply_refuses_downgrades_and_tampered_staging() {
        let fx = fixture();
        let l = FakeLauncher::new(&fx.layout, Behavior::Confirms);
        assert!(matches!(
            begin_apply(&fx.layout, "1.1.0", "1.1.0", &Free, &l, 1, 0),
            Err(UpdateError::NotNewer)
        ));
        assert!(matches!(
            begin_apply(&fx.layout, "1.1.0", "2.0.0", &Free, &l, 1, 0),
            Err(UpdateError::NotNewer)
        ));
        fs::write(staged_app_dir(&fx.layout, "1.1.0").join(MAIN_EXE), b"evil").unwrap();
        assert!(matches!(
            begin_apply(&fx.layout, "1.1.0", "1.0.0", &Free, &l, 1, 0),
            Err(UpdateError::BadPackage(_))
        ));
        assert!(l.helpers.borrow().is_empty());
    }

    #[test]
    fn helper_swaps_starts_the_new_app_and_confirms() {
        let fx = fixture();
        begin(&fx, &Free).0.unwrap();
        let l = FakeLauncher::new(&fx.layout, Behavior::Confirms);
        let out = run_apply(&fx.layout, &services(&l, &Gone, &Free), 4242, &|| 200).unwrap();
        assert_eq!(
            out,
            Outcome::Applied {
                version: "1.1.0".into()
            }
        );
        assert_eq!(read(fx.layout.main_exe()), "new shell 1.1.0");
        assert!(!fx.layout.previous().exists());
        assert!(!fx.layout.staging().exists());
        assert_eq!(Journal::read(&fx.layout).unwrap().state, State::Confirmed);
        assert_eq!(
            crate::install::read_installed_version(&fx.layout).as_deref(),
            Some("1.1.0")
        );
        let record: crate::install::InstallRecord =
            serde_json::from_slice(&fs::read(fx.layout.root().join("install.json")).unwrap())
                .unwrap();
        assert_eq!(record.version, "1.1.0");
        assert_eq!(l.started.borrow()[0].1, ["--first-start", "1.1.0"]);
    }

    #[test]
    fn silent_new_version_is_rolled_back_killed_and_remembered() {
        let fx = fixture();
        begin(&fx, &Free).0.unwrap();
        let l = FakeLauncher::new(&fx.layout, Behavior::Silent);
        let out = run_apply(&fx.layout, &services(&l, &Gone, &Free), 4242, &|| 200).unwrap();
        assert!(matches!(
            out,
            Outcome::RolledBack {
                reason: "no health confirmation in time",
                ..
            }
        ));
        assert!(l.killed.get());
        assert_eq!(read(fx.layout.main_exe()), "old shell");
        assert!(!fx.layout.previous().exists());
        assert_eq!(Journal::read(&fx.layout).unwrap().state, State::RolledBack);
        assert_eq!(
            crate::install::read_installed_version(&fx.layout).as_deref(),
            Some("1.0.0")
        );
        assert_eq!(cache::read_rejected(&fx.layout.update_state()), ["1.1.0"]);
        // the old app was relaunched
        assert_eq!(l.started.borrow().last().unwrap().1, ["--after-rollback"]);
    }

    #[test]
    fn confirmed_app_can_enter_an_exam_without_failing_helper_health() {
        let fx = fixture();
        begin(&fx, &Free).0.unwrap();
        let launcher = FakeLauncher::new(&fx.layout, Behavior::ConfirmsThenBusy);
        assert_eq!(
            run_apply(&fx.layout, &services(&launcher, &Gone, &Free), 0, &|| 300).unwrap(),
            Outcome::Applied {
                version: "1.1.0".into()
            }
        );
        assert!(launcher.refuse_operation.get());
        assert_eq!(
            Journal::load(&fx.layout).unwrap().unwrap().state,
            State::Confirmed
        );
        assert_eq!(read(fx.layout.main_exe()), "new shell 1.1.0");
        assert!(!launcher.killed.get());
        assert_eq!(launcher.started.borrow().len(), 1);
    }

    #[test]
    fn live_shell_exclusion_refuses_apply_rollback_and_recovery_without_mutation() {
        for state in [State::Staged, State::Swapped, State::Swapping] {
            let fx = fixture();
            if state != State::Staged {
                swap(&fx.layout, "1.1.0", &NoSleep).unwrap();
            }
            let journal = Journal::at(state, "1.0.0", "1.1.0", 200);
            journal.write(&fx.layout).unwrap();
            let launcher = FakeLauncher::new(&fx.layout, Behavior::Confirms);
            launcher.refuse_exclusion.set(true);
            let services = services(&launcher, &Gone, &Free);
            let result = match state {
                State::Staged => run_apply(&fx.layout, &services, 0, &|| 300),
                State::Swapped => run_rollback(&fx.layout, &services, 0, &|| 300),
                State::Swapping => run_recovery(&fx.layout, &services, 0, &|| 300),
                _ => unreachable!(),
            };
            assert!(
                matches!(result, Err(UpdateError::Io(ref error)) if error.kind() == io::ErrorKind::WouldBlock)
            );
            assert_eq!(Journal::load(&fx.layout).unwrap().unwrap(), journal);
            assert_eq!(
                read(fx.layout.main_exe()),
                if state == State::Staged {
                    "old shell"
                } else {
                    "new shell 1.1.0"
                }
            );
            assert_eq!(fx.layout.previous().exists(), state != State::Staged);
            assert!(fx.layout.staging().exists());
            assert!(launcher.started.borrow().is_empty());
            assert!(!launcher.operation_held.get() && !launcher.exclusion_held.get());
            launcher.refuse_exclusion.set(false);
            let result = match state {
                State::Staged => run_apply(&fx.layout, &services, 0, &|| 301),
                State::Swapped => run_rollback(&fx.layout, &services, 0, &|| 301),
                State::Swapping => run_recovery(&fx.layout, &services, 0, &|| 301),
                _ => unreachable!(),
            };
            assert!(result.is_ok());
            assert_eq!(launcher.started.borrow().len(), 1);
            assert!(!launcher.operation_held.get() && !launcher.exclusion_held.get());
        }
    }

    #[test]
    fn unconfirmed_termination_preserves_both_versions_and_swapped_journal() {
        let fx = fixture();
        begin(&fx, &Free).0.unwrap();
        let launcher = FakeLauncher::new(&fx.layout, Behavior::Unkillable);
        let error = run_apply(
            &fx.layout,
            &services(&launcher, &Gone, &Free),
            4242,
            &|| 200,
        )
        .unwrap_err();
        assert!(
            matches!(error, UpdateError::Io(ref error) if error.kind() == io::ErrorKind::TimedOut)
        );
        assert!(launcher.killed.get());
        assert_eq!(read(fx.layout.main_exe()), "new shell 1.1.0");
        assert_eq!(read(fx.layout.previous().join(MAIN_EXE)), "old shell");
        assert_eq!(
            Journal::load(&fx.layout).unwrap().unwrap(),
            Journal::at(State::Swapped, "1.0.0", "1.1.0", 200)
        );
        assert!(fx.layout.staging().exists());
        assert!(!fx.layout.root().join("failed").exists());
        assert!(cache::read_rejected(&fx.layout.update_state()).is_empty());
        assert_eq!(launcher.started.borrow().len(), 1);
    }

    #[test]
    fn unconfirmed_failed_launch_preserves_both_versions_without_rollback_or_relaunch() {
        let fx = fixture();
        begin(&fx, &Free).0.unwrap();
        let launcher = FakeLauncher::new(&fx.layout, Behavior::FailedStartUnkillable);
        let error = run_apply(
            &fx.layout,
            &services(&launcher, &Gone, &Free),
            4242,
            &|| 200,
        )
        .unwrap_err();
        assert!(
            matches!(error, UpdateError::Io(ref error) if error.get_ref().is_some_and(|cause| cause.is::<crate::error::UnconfirmedAppTermination>()))
        );
        assert_eq!(read(fx.layout.main_exe()), "new shell 1.1.0");
        assert_eq!(read(fx.layout.previous().join(MAIN_EXE)), "old shell");
        assert_eq!(
            Journal::load(&fx.layout).unwrap(),
            Some(Journal::at(State::Swapped, "1.0.0", "1.1.0", 200))
        );
        assert!(fx.layout.staging().exists());
        assert!(!fx.layout.root().join("failed").exists());
        assert!(cache::read_rejected(&fx.layout.update_state()).is_empty());
        assert_eq!(launcher.started.borrow().len(), 1);
        assert!(!launcher.operation_held.get() && !launcher.exclusion_held.get());
    }

    #[test]
    fn a_new_version_that_dies_at_once_is_rolled_back_without_waiting_the_full_timeout() {
        let fx = fixture();
        begin(&fx, &Free).0.unwrap();
        let l = FakeLauncher::new(&fx.layout, Behavior::Dies);
        let slept = Cell::new(0u32);
        struct Count<'a>(&'a Cell<u32>);
        impl Sleeper for Count<'_> {
            fn sleep(&self, _: Duration) {
                self.0.set(self.0.get() + 1);
            }
        }
        let c = Count(&slept);
        let s = Services {
            launcher: &l,
            waiter: &Gone,
            activity: &Free,
            sleeper: &c,
        };
        let out = run_apply(&fx.layout, &s, 4242, &|| 200).unwrap();
        assert!(matches!(
            out,
            Outcome::RolledBack {
                reason: "new version exited before confirming",
                ..
            }
        ));
        assert!(slept.get() < 5);
        assert_eq!(read(fx.layout.main_exe()), "old shell");
    }

    #[test]
    fn a_new_version_that_cannot_start_is_rolled_back() {
        let fx = fixture();
        begin(&fx, &Free).0.unwrap();
        let l = FakeLauncher::new(&fx.layout, Behavior::WontStart);
        let out = run_apply(&fx.layout, &services(&l, &Gone, &Free), 4242, &|| 200).unwrap();
        assert!(matches!(
            out,
            Outcome::RolledBack {
                reason: "new version did not start",
                ..
            }
        ));
        assert_eq!(read(fx.layout.main_exe()), "old shell");
    }

    #[test]
    fn nothing_changes_when_the_parent_stays_or_an_exam_started() {
        let fx = fixture();
        begin(&fx, &Free).0.unwrap();
        let l = FakeLauncher::new(&fx.layout, Behavior::Confirms);
        assert_eq!(
            run_apply(&fx.layout, &services(&l, &Stuck, &Free), 4242, &|| 200).unwrap(),
            Outcome::ParentStillRunning
        );
        assert_eq!(read(fx.layout.main_exe()), "old shell");
        let locked = Busy(UpdateContext {
            installed: true,
            locked: true,
            ..Default::default()
        });
        assert_eq!(
            run_apply(&fx.layout, &services(&l, &Gone, &locked), 4242, &|| 200).unwrap(),
            Outcome::RefusedLocked
        );
        assert_eq!(read(fx.layout.main_exe()), "old shell");
        // the old app is started again and does not find a "busy" journal
        assert!(Journal::read(&fx.layout).is_none());
        assert_eq!(
            startup_check(&fx.layout, "1.0.0", 201),
            StartupAction::Proceed
        );
        assert!(
            l.started
                .borrow()
                .iter()
                .any(|(c, a)| c == "old shell" && a.is_empty())
        );
    }

    #[test]
    fn marker_files_count_as_locked() {
        let t = TempDir::new("marker");
        let probe = MarkerActivity {
            data_dir: t.path().to_path_buf(),
        };
        assert!(probe.context().may_install().is_ok());
        fs::write(t.path().join("locked.marker"), b"{}").unwrap();
        assert!(probe.context().may_install().is_err());
        fs::remove_file(t.path().join("locked.marker")).unwrap();
        fs::write(t.path().join("prelock.marker"), b"{}").unwrap();
        assert!(probe.context().may_install().is_err());
        fs::remove_file(t.path().join("prelock.marker")).unwrap();
        for name in ["native-lock.dat", "native-lock.dev.dat"] {
            let path = t.path().join(name);
            fs::write(&path, b"saved native lock").unwrap();
            assert!(probe.context().may_install().is_err());
            fs::remove_file(&path).unwrap();
            fs::create_dir(&path).unwrap();
            assert!(probe.context().may_install().is_err());
            fs::remove_dir(path).unwrap();
        }
        let universal = t.path().join(crate::paths::ACTIVE_EXAM_MARKER);
        fs::write(&universal, b"unreadable protected state").unwrap();
        assert!(probe.context().may_install().is_err());
        fs::remove_file(&universal).unwrap();
        fs::create_dir(&universal).unwrap();
        assert!(probe.context().may_install().is_err());
    }

    #[test]
    fn tampering_after_begin_is_caught_by_the_helper() {
        let fx = fixture();
        begin(&fx, &Free).0.unwrap();
        fs::write(
            staged_app_dir(&fx.layout, "1.1.0").join(WATCHDOG_EXE),
            b"swapped by malware",
        )
        .unwrap();
        let l = FakeLauncher::new(&fx.layout, Behavior::Confirms);
        assert!(run_apply(&fx.layout, &services(&l, &Gone, &Free), 1, &|| 200).is_err());
        assert_eq!(read(fx.layout.main_exe()), "old shell");
        assert!(!fx.layout.staged("1.1.0").exists());
    }

    #[test]
    fn startup_check_counts_unconfirmed_starts_then_demands_a_rollback() {
        let fx = fixture();
        Journal {
            state: State::Swapped,
            from: "1.0.0".into(),
            to: "1.1.0".into(),
            starts: 0,
            updated: 0,
            reason: None,
        }
        .write(&fx.layout)
        .unwrap();
        assert_eq!(
            startup_check(&fx.layout, "1.1.0", 10),
            StartupAction::ProceedFirstStart {
                version: "1.1.0".into(),
                attempt: 1
            }
        );
        assert_eq!(
            startup_check(&fx.layout, "1.1.0", 11),
            StartupAction::ProceedFirstStart {
                version: "1.1.0".into(),
                attempt: 2
            }
        );
        assert_eq!(
            startup_check(&fx.layout, "1.1.0", 12),
            StartupAction::RollbackNow
        );
        // a different running version (a dev build) is left alone
        assert_eq!(
            startup_check(&fx.layout, "9.9.9", 13),
            StartupAction::Proceed
        );
    }

    #[test]
    fn confirming_ends_the_first_start_and_removes_previous() {
        let fx = fixture();
        fs::create_dir_all(fx.layout.previous()).unwrap();
        Journal {
            state: State::Swapped,
            from: "1.0.0".into(),
            to: "1.1.0".into(),
            starts: 1,
            updated: 0,
            reason: None,
        }
        .write(&fx.layout)
        .unwrap();
        confirm_healthy(&fx.layout, "1.0.5", 5).unwrap(); // wrong version: ignored
        assert_eq!(Journal::read(&fx.layout).unwrap().state, State::Swapped);
        confirm_healthy(&fx.layout, "1.1.0", 5).unwrap();
        assert_eq!(Journal::read(&fx.layout).unwrap().state, State::Confirmed);
        assert!(!fx.layout.previous().exists());
        assert_eq!(
            startup_check(&fx.layout, "1.1.0", 6),
            StartupAction::Proceed
        );
    }

    #[test]
    fn repeated_failed_starts_roll_back_through_the_helper() {
        let fx = fixture();
        begin(&fx, &Free).0.unwrap();
        let l = FakeLauncher::new(&fx.layout, Behavior::Silent);
        // swap manually then make the new version crash on every start
        let out = run_apply(&fx.layout, &services(&l, &Gone, &Free), 1, &|| 200).unwrap();
        assert!(matches!(out, Outcome::RolledBack { .. }));
        // set up the other path: Swapped journal + previous present, helper in rollback mode
        let fx = fixture();
        fs::create_dir_all(fx.layout.previous()).unwrap();
        fs::write(fx.layout.previous().join(MAIN_EXE), b"old shell").unwrap();
        fs::write(fx.layout.main_exe(), b"broken new").unwrap();
        Journal {
            state: State::Swapped,
            from: "1.0.0".into(),
            to: "1.1.0".into(),
            starts: 3,
            updated: 0,
            reason: None,
        }
        .write(&fx.layout)
        .unwrap();
        let l = FakeLauncher::new(&fx.layout, Behavior::Silent);
        begin_rollback(&fx.layout, &l, 77).unwrap();
        assert_eq!(
            l.helpers.borrow()[0],
            ["--rollback-update", "--wait-pid", "77"]
        );
        let out = run_rollback(&fx.layout, &services(&l, &Gone, &Free), 77, &|| 300).unwrap();
        assert!(matches!(out, Outcome::RolledBack { .. }));
        assert_eq!(read(fx.layout.main_exe()), "old shell");
        assert_eq!(cache::read_rejected(&fx.layout.update_state()), ["1.1.0"]);
    }

    #[test]
    fn a_failed_second_rename_puts_the_old_version_back() {
        let fx = fixture();
        fs::remove_dir_all(staged_app_dir(&fx.layout, "1.1.0")).unwrap(); // second rename will fail
        assert!(swap(&fx.layout, "1.1.0", &NoSleep).is_err());
        assert_eq!(read(fx.layout.main_exe()), "old shell");
        assert!(!fx.layout.previous().exists());
    }

    #[test]
    fn interrupted_swaps_recover() {
        // between the renames: current missing, previous holds the old version
        let fx = fixture();
        Journal {
            state: State::Swapping,
            from: "1.0.0".into(),
            to: "1.1.0".into(),
            starts: 0,
            updated: 0,
            reason: None,
        }
        .write(&fx.layout)
        .unwrap();
        fs::rename(fx.layout.current(), fx.layout.previous()).unwrap();
        recover_interrupted(&fx.layout, 9).unwrap();
        assert_eq!(read(fx.layout.main_exe()), "old shell");
        assert_eq!(Journal::read(&fx.layout).unwrap().state, State::Staged);
        // after both renames: new version is in current, still unconfirmed
        let fx = fixture();
        Journal {
            state: State::Swapping,
            from: "1.0.0".into(),
            to: "1.1.0".into(),
            starts: 0,
            updated: 0,
            reason: None,
        }
        .write(&fx.layout)
        .unwrap();
        swap(&fx.layout, "1.1.0", &NoSleep).unwrap();
        recover_interrupted(&fx.layout, 9).unwrap();
        assert_eq!(Journal::read(&fx.layout).unwrap().state, State::Swapped);
        // before the first rename
        let fx = fixture();
        Journal {
            state: State::Swapping,
            from: "1.0.0".into(),
            to: "1.1.0".into(),
            starts: 0,
            updated: 0,
            reason: None,
        }
        .write(&fx.layout)
        .unwrap();
        recover_interrupted(&fx.layout, 9).unwrap();
        assert_eq!(Journal::read(&fx.layout).unwrap().state, State::Staged);
        assert_eq!(read(fx.layout.main_exe()), "old shell");
    }

    #[test]
    fn startup_waits_for_a_fresh_updater_and_recovers_a_stale_one() {
        let fx = fixture();
        Journal {
            state: State::Swapping,
            from: "1.0.0".into(),
            to: "1.1.0".into(),
            starts: 0,
            updated: 1000,
            reason: None,
        }
        .write(&fx.layout)
        .unwrap();
        assert_eq!(
            startup_check(&fx.layout, "1.0.0", 1010),
            StartupAction::UpdaterBusy
        );
        fs::rename(fx.layout.current(), fx.layout.previous()).unwrap();
        assert_eq!(
            startup_check(&fx.layout, "1.0.0", 1000 + BUSY_SECONDS + 1),
            StartupAction::RecoveryRequired
        );
        assert!(!fx.layout.current().exists());
        // a stale Staged journal does not block the app forever
        Journal {
            state: State::Staged,
            from: "1.0.0".into(),
            to: "1.1.0".into(),
            starts: 0,
            updated: 1000,
            reason: None,
        }
        .write(&fx.layout)
        .unwrap();
        assert_eq!(
            startup_check(&fx.layout, "1.0.0", 1010),
            StartupAction::UpdaterBusy
        );
        assert_eq!(
            startup_check(&fx.layout, "1.0.0", 5000),
            StartupAction::RecoveryRequired
        );
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn swap_refuses_linked_directories_before_removing_backup() {
        for slot in ["current", "previous", "staged", "staging", "version"] {
            let fx = fixture();
            fs::create_dir_all(fx.layout.previous()).unwrap();
            fs::write(fx.layout.previous().join("keep"), b"backup").unwrap();
            let path = match slot {
                "current" => fx.layout.current(),
                "previous" => fx.layout.previous(),
                "staging" => fx.layout.staging(),
                "version" => fx.layout.staged("1.1.0"),
                _ => staged_app_dir(&fx.layout, "1.1.0"),
            };
            let outside = fx.layout.root().join("outside");
            fs::rename(&path, &outside).unwrap();
            crate::testutil::directory_link(&outside, &path);
            assert!(swap(&fx.layout, "1.1.0", &NoSleep).is_err(), "{slot}");
            if matches!(slot, "staging" | "version") {
                assert!(load_manifest(&fx.layout, "1.1.0").is_err());
            }
            assert_eq!(read(fx.layout.main_exe()), "old shell");
            assert_eq!(read(fx.layout.previous().join("keep")), "backup");
            assert!(staged_app_dir(&fx.layout, "1.1.0").exists());
            crate::testutil::remove_directory_link(&path);
        }
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn rollback_refuses_linked_slots_before_renaming_or_removing_evidence() {
        for slot in ["current", "previous", "failed"] {
            let fx = fixture();
            swap(&fx.layout, "1.1.0", &NoSleep).unwrap();
            let failed = fx.layout.root().join("failed");
            fs::create_dir_all(&failed).unwrap();
            fs::write(failed.join("keep"), b"failed evidence").unwrap();
            let path = match slot {
                "current" => fx.layout.current(),
                "previous" => fx.layout.previous(),
                _ => failed.clone(),
            };
            let outside = fx.layout.root().join("outside");
            fs::rename(&path, &outside).unwrap();
            crate::testutil::directory_link(&outside, &path);
            assert!(swap_back(&fx.layout, &NoSleep).is_err(), "{slot}");
            assert_eq!(read(fx.layout.main_exe()), "new shell 1.1.0");
            assert_eq!(read(fx.layout.previous().join(MAIN_EXE)), "old shell");
            assert_eq!(read(failed.join("keep")), "failed evidence");
            crate::testutil::remove_directory_link(&path);
        }
    }

    #[test]
    fn failed_swap_preserves_its_journal_until_recovery_succeeds() {
        let fx = fixture();
        begin(&fx, &Free).0.unwrap();
        fs::write(fx.layout.previous(), b"blocked slot").unwrap();
        let launcher = FakeLauncher::new(&fx.layout, Behavior::Confirms);
        assert!(run_apply(&fx.layout, &services(&launcher, &Gone, &Free), 1, &|| 200).is_err());
        assert_eq!(
            Journal::load(&fx.layout).unwrap().unwrap().state,
            State::Swapping
        );
        assert_eq!(read(fx.layout.main_exe()), "old shell");
        assert!(launcher.started.borrow().is_empty());
        assert!(recover_interrupted(&fx.layout, 500).is_err());
        assert_eq!(read(fx.layout.previous()), "blocked slot");
        fs::remove_file(fx.layout.previous()).unwrap();
        recover_interrupted(&fx.layout, 500).unwrap();
        assert_eq!(
            Journal::load(&fx.layout).unwrap().unwrap().state,
            State::Staged
        );
    }

    #[test]
    fn recovery_refuses_ambiguous_or_tampered_swap_without_destroying_evidence() {
        let fx = fixture();
        Journal::at(State::Swapping, "1.0.0", "1.1.0", 0)
            .write(&fx.layout)
            .unwrap();
        fs::remove_dir_all(staged_app_dir(&fx.layout, "1.1.0")).unwrap();
        assert!(recover_interrupted(&fx.layout, 500).is_err());
        assert_eq!(
            Journal::load(&fx.layout).unwrap().unwrap().state,
            State::Swapping
        );
        assert_eq!(read(fx.layout.main_exe()), "old shell");
        let fx = fixture();
        Journal::at(State::Swapping, "1.0.0", "1.1.0", 0)
            .write(&fx.layout)
            .unwrap();
        swap(&fx.layout, "1.1.0", &NoSleep).unwrap();
        fs::write(fx.layout.main_exe(), b"altered new version").unwrap();
        assert!(recover_interrupted(&fx.layout, 500).is_err());
        assert_eq!(
            Journal::load(&fx.layout).unwrap().unwrap().state,
            State::Swapping
        );
        assert_eq!(read(fx.layout.previous().join(MAIN_EXE)), "old shell");
    }

    #[test]
    fn rollback_refuses_missing_or_nonregular_application_before_mutation() {
        for nonregular in [false, true] {
            let fx = fixture();
            swap(&fx.layout, "1.1.0", &NoSleep).unwrap();
            let source = fx.layout.previous().join(MAIN_EXE);
            fs::remove_file(&source).unwrap();
            if nonregular {
                fs::create_dir(&source).unwrap();
            }
            let failed = fx.layout.root().join("failed");
            fs::create_dir(&failed).unwrap();
            fs::write(failed.join("evidence"), b"retained").unwrap();
            assert!(swap_back(&fx.layout, &NoSleep).is_err());
            assert_eq!(read(fx.layout.main_exe()), "new shell 1.1.0");
            assert_eq!(read(failed.join("evidence")), "retained");
            assert_eq!(read(fx.layout.previous().join(WATCHDOG_EXE)), "old dog");
        }
    }

    #[test]
    fn interrupted_rollback_preserves_evidence_until_restored_application_is_valid() {
        for point in 0..3 {
            for nonregular in [false, true] {
                let fx = fixture();
                swap(&fx.layout, "1.1.0", &NoSleep).unwrap();
                let journal = Journal::at(State::RollingBack, "1.0.0", "1.1.0", 0);
                journal.write(&fx.layout).unwrap();
                let failed = fx.layout.root().join("failed");
                if point >= 1 {
                    fs::rename(fx.layout.current(), &failed).unwrap();
                }
                if point >= 2 {
                    fs::rename(fx.layout.previous(), fx.layout.current()).unwrap();
                }
                let restored = if point >= 2 {
                    fx.layout.main_exe()
                } else {
                    fx.layout.previous().join(MAIN_EXE)
                };
                fs::remove_file(&restored).unwrap();
                if nonregular {
                    fs::create_dir(&restored).unwrap();
                }
                let launcher = FakeLauncher::new(&fx.layout, Behavior::Silent);
                for now in [500, 501] {
                    assert!(
                        run_recovery(&fx.layout, &services(&launcher, &Gone, &Free), 1, &|| now,)
                            .is_err()
                    );
                    assert_eq!(Journal::load(&fx.layout).unwrap(), Some(journal.clone()));
                    assert!(launcher.started.borrow().is_empty());
                    assert!(cache::read_rejected(&fx.layout.update_state()).is_empty());
                    assert!(fx.layout.staged("1.1.0").join("manifest.json").is_file());
                    let new_app = if point == 0 {
                        fx.layout.main_exe()
                    } else {
                        failed.join(MAIN_EXE)
                    };
                    assert_eq!(read(new_app), "new shell 1.1.0");
                    assert_eq!(
                        startup_check(&fx.layout, "1.0.0", now),
                        StartupAction::RecoveryRequired
                    );
                }
                if nonregular {
                    fs::remove_dir(&restored).unwrap();
                }
                fs::write(&restored, b"old shell").unwrap();
                run_recovery(&fx.layout, &services(&launcher, &Gone, &Free), 1, &|| 502).unwrap();
                assert_eq!(read(fx.layout.main_exe()), "old shell");
                assert_eq!(
                    Journal::load(&fx.layout).unwrap().unwrap().state,
                    State::RolledBack
                );
                assert_eq!(launcher.started.borrow().len(), 1);
                assert!(!failed.exists());
            }
        }
    }

    #[test]
    fn every_interrupted_rollback_rename_recovers_the_old_version() {
        for point in 0..4 {
            let fx = fixture();
            swap(&fx.layout, "1.1.0", &NoSleep).unwrap();
            Journal::at(State::RollingBack, "1.0.0", "1.1.0", 0)
                .write(&fx.layout)
                .unwrap();
            let failed = fx.layout.root().join("failed");
            if point >= 1 {
                fs::rename(fx.layout.current(), &failed).unwrap();
            }
            if point >= 2 {
                fs::rename(fx.layout.previous(), fx.layout.current()).unwrap();
            }
            if point >= 3 {
                fs::remove_dir_all(&failed).unwrap();
            }
            assert_eq!(
                startup_check(&fx.layout, "1.1.0", 500),
                StartupAction::RecoveryRequired
            );
            recover_interrupted(&fx.layout, 500).unwrap();
            assert_eq!(read(fx.layout.main_exe()), "old shell");
            assert_eq!(
                Journal::load(&fx.layout).unwrap().unwrap().state,
                State::RolledBack
            );
            assert_eq!(cache::read_rejected(&fx.layout.update_state()), ["1.1.0"]);
            assert!(!failed.exists());
            recover_interrupted(&fx.layout, 501).unwrap();
            assert_eq!(read(fx.layout.main_exe()), "old shell");
        }
    }

    #[test]
    fn rollback_recovery_respects_exam_activity_and_relaunches_only_after_restoring() {
        let fx = fixture();
        swap(&fx.layout, "1.1.0", &NoSleep).unwrap();
        Journal::at(State::RollingBack, "1.0.0", "1.1.0", 0)
            .write(&fx.layout)
            .unwrap();
        let launcher = FakeLauncher::new(&fx.layout, Behavior::Silent);
        let locked = Busy(UpdateContext {
            installed: true,
            locked: true,
            ..Default::default()
        });
        assert_eq!(
            run_recovery(&fx.layout, &services(&launcher, &Gone, &locked), 1, &|| 500).unwrap(),
            Outcome::RefusedLocked
        );
        assert!(launcher.started.borrow().is_empty());
        assert_eq!(read(fx.layout.main_exe()), "new shell 1.1.0");
        assert_eq!(
            run_recovery(&fx.layout, &services(&launcher, &Gone, &Free), 1, &|| 500).unwrap(),
            Outcome::Nothing
        );
        assert_eq!(read(fx.layout.main_exe()), "old shell");
        assert_eq!(
            launcher.started.borrow().last().unwrap().1,
            ["--after-rollback"]
        );
    }

    #[test]
    fn first_start_failures_name_what_is_wrong() {
        let fx = fixture();
        assert!(first_start_failures(&fx.layout, true).is_empty());
        assert_eq!(
            first_start_failures(&fx.layout, false),
            ["WebView2 runtime missing"]
        );
        fs::remove_file(fx.layout.current().join(WATCHDOG_EXE)).unwrap();
        assert_eq!(
            first_start_failures(&fx.layout, true),
            ["watchdog exe missing"]
        );
    }

    #[test]
    fn first_start_probe_preserves_existing_files_and_hardlinks() {
        for hardlink in [false, true] {
            let fx = fixture();
            fs::create_dir_all(fx.layout.data_dir()).unwrap();
            let probe = fx
                .layout
                .data_dir()
                .join(format!(".health-{}", std::process::id()));
            let existing = fx.layout.data_dir().join("existing-data");
            fs::write(&existing, b"preserve existing data").unwrap();
            if hardlink {
                fs::hard_link(&existing, &probe).unwrap();
            } else {
                fs::write(&probe, b"preserve existing data").unwrap();
            }
            assert_eq!(
                first_start_failures(&fx.layout, true),
                ["data folder not writable"]
            );
            assert_eq!(fs::read(&existing).unwrap(), b"preserve existing data");
            assert_eq!(fs::read(&probe).unwrap(), b"preserve existing data");
            fs::remove_file(&probe).unwrap();
            assert!(first_start_failures(&fx.layout, true).is_empty());
            assert!(!probe.exists());
        }
    }

    #[cfg(windows)]
    #[test]
    fn first_start_probe_refuses_a_redirected_data_directory() {
        let fx = fixture();
        let original = fx._t.path().join("original");
        fs::create_dir(&original).unwrap();
        fs::write(original.join("keep"), b"preserve existing data").unwrap();
        fs::create_dir_all(fx.layout.data_dir().parent().unwrap()).unwrap();
        crate::testutil::directory_link(&original, &fx.layout.data_dir());
        assert_eq!(
            first_start_failures(&fx.layout, true),
            ["data folder not writable"]
        );
        assert_eq!(
            fs::read(original.join("keep")).unwrap(),
            b"preserve existing data"
        );
        assert_eq!(fs::read_dir(&original).unwrap().count(), 1);
        crate::testutil::remove_directory_link(&fx.layout.data_dir());
    }

    #[cfg(unix)]
    #[test]
    fn first_start_probe_preserves_live_and_dangling_symlinks() {
        for dangling in [false, true] {
            let fx = fixture();
            fs::create_dir_all(fx.layout.data_dir()).unwrap();
            let probe = fx
                .layout
                .data_dir()
                .join(format!(".health-{}", std::process::id()));
            let existing = fx.layout.data_dir().join("existing-data");
            if !dangling {
                fs::write(&existing, b"preserve existing data").unwrap();
            }
            std::os::unix::fs::symlink(&existing, &probe).unwrap();
            assert_eq!(
                first_start_failures(&fx.layout, true),
                ["data folder not writable"]
            );
            assert!(
                fs::symlink_metadata(&probe)
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
            if dangling {
                assert!(!existing.exists());
            } else {
                assert_eq!(fs::read(&existing).unwrap(), b"preserve existing data");
            }
        }
    }
}
