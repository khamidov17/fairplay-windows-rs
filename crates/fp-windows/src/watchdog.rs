use crate::accessibility::WindowsAccessibility;
use crate::recovery::WindowsPolicyJournal;
use crate::runtime::{ApplicationLease, ProcessWatch};
use fp_core::recovery::{Owner, RecoveryError, RestoreReport};
use fp_core::watchdog::{NativeWatch, ParentState, Ready, Step};
use std::io;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::null_mut;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_PIPE_NOT_CONNECTED, HANDLE_FLAG_INHERIT, SetHandleInformation,
};
use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType, ReadFile};
use windows_sys::Win32::System::Pipes::PeekNamedPipe;

pub const JOURNAL_FILE: &str = "policy-journal.dat";

pub struct ReleasePipe {
    handle: OwnedHandle,
    closed: bool,
}

impl ReleasePipe {
    pub fn new(handle: OwnedHandle) -> io::Result<Self> {
        if unsafe { GetFileType(handle.as_raw_handle()) } != FILE_TYPE_PIPE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "watchdog input is not a pipe",
            ));
        }
        if unsafe { SetHandleInformation(handle.as_raw_handle(), HANDLE_FLAG_INHERIT, 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut available = 0;
        if unsafe {
            PeekNamedPipe(
                handle.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                &mut available,
                null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            handle,
            closed: false,
        })
    }

    fn poll(&mut self, watch: &mut NativeWatch) -> io::Result<()> {
        if self.closed {
            return Ok(());
        }
        let mut budget = 4096;
        while budget != 0 {
            let mut available = 0;
            if unsafe {
                PeekNamedPipe(
                    self.handle.as_raw_handle(),
                    null_mut(),
                    0,
                    null_mut(),
                    &mut available,
                    null_mut(),
                )
            } == 0
            {
                return self.handle_error(watch);
            }
            if available == 0 {
                return Ok(());
            }
            let mut bytes = [0; 64];
            let mut read = 0;
            let count = available.min(bytes.len() as u32).min(budget);
            if unsafe {
                ReadFile(
                    self.handle.as_raw_handle(),
                    bytes.as_mut_ptr(),
                    count,
                    &mut read,
                    null_mut(),
                )
            } == 0
            {
                return self.handle_error(watch);
            }
            if read == 0 || read > count {
                return Err(io::Error::other("watchdog pipe returned invalid length"));
            }
            watch.receive(&bytes[..read as usize]);
            budget -= read;
        }
        Ok(())
    }

    fn handle_error(&mut self, watch: &mut NativeWatch) -> io::Result<()> {
        let error = io::Error::last_os_error();
        if matches!(error.raw_os_error(), Some(code) if code == ERROR_BROKEN_PIPE as i32 || code == ERROR_PIPE_NOT_CONNECTED as i32)
        {
            self.closed = true;
            watch.close_channel();
            Ok(())
        } else {
            Err(error)
        }
    }
}

pub struct ParentMonitor {
    parent: ProcessWatch,
    owner: Owner,
    pipe: ReleasePipe,
    watch: NativeWatch,
    death_observed: Option<Instant>,
    recovery_ready: bool,
}

impl ParentMonitor {
    pub fn verified_parent_image(&self) -> io::Result<crate::helper_launch::VerifiedParentImage> {
        crate::helper_launch::VerifiedParentImage::capture(&self.parent)
    }

    pub fn native_restart(&self) -> bool {
        self.watch.native_restart()
    }

    pub fn managed_restart(&self) -> bool {
        self.watch.managed_restart()
    }

    pub fn restart_armed(&self) -> bool {
        self.watch.restart_armed()
    }

    pub fn attach(owner: Owner, pipe: ReleasePipe) -> io::Result<Self> {
        if owner.pid == std::process::id() || owner.generation == 0 || owner.creation_filetime == 0
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid watchdog owner",
            ));
        }
        let parent = ProcessWatch::open(owner.pid)?;
        if parent.identity().creation_filetime() != owner.creation_filetime {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "watchdog parent identity changed",
            ));
        }
        Ok(Self {
            parent,
            owner,
            pipe,
            watch: NativeWatch::default(),
            death_observed: None,
            recovery_ready: false,
        })
    }

    pub fn readiness(&self) -> io::Result<Ready> {
        if self.parent.has_exited()? {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "watchdog parent has exited",
            ));
        }
        let helper = ProcessWatch::current()?.identity();
        Ok(Ready {
            owner: self.owner,
            helper_pid: helper.pid(),
            helper_creation_filetime: helper.creation_filetime(),
        })
    }

    pub fn poll(&mut self) -> io::Result<Step> {
        self.pipe.poll(&mut self.watch)?;
        let parent = if self.parent.has_exited()? {
            let observed = self.death_observed.get_or_insert_with(Instant::now);
            if observed.elapsed() < Duration::from_millis(200) {
                ParentState::Alive
            } else {
                ParentState::Dead
            }
        } else {
            ParentState::Alive
        };
        let step = self.watch.step(parent);
        self.recovery_ready = step == Step::RestoreAndRequireRestart;
        Ok(step)
    }

    pub fn recover(&mut self, directory: &Path) -> Result<RestoreReport, RecoveryError> {
        self.recover_with(directory, |_| Ok(()))
    }

    pub fn recover_with(
        &mut self,
        directory: &Path,
        additional: impl FnOnce(&ApplicationLease) -> Result<(), RecoveryError>,
    ) -> Result<RestoreReport, RecoveryError> {
        self.recover_with_intent(directory, |lease, _| additional(lease))
    }

    /// Run `act` with the application lease while the parent is proven dead and recovery is authorised,
    /// without restoring anything. The lease is released when `act` returns.
    pub fn with_recovery_lease<R>(
        &mut self,
        directory: &Path,
        act: impl FnOnce(&ApplicationLease, Option<fp_core::watchdog::RestartMode>) -> R,
    ) -> Result<R, RecoveryError> {
        if !self.recovery_ready
            || self.poll().map_err(|_| RecoveryError::Unavailable)?
                != Step::RestoreAndRequireRestart
        {
            return Err(RecoveryError::OwnerNotAuthorized);
        }
        let intent = self.watch.restart_mode();
        let lease = ApplicationLease::acquire(directory).map_err(|_| RecoveryError::Unavailable)?;
        Ok(act(&lease, intent))
    }

    pub fn recover_with_intent(
        &mut self,
        directory: &Path,
        additional: impl FnOnce(
            &ApplicationLease,
            Option<fp_core::watchdog::RestartMode>,
        ) -> Result<(), RecoveryError>,
    ) -> Result<RestoreReport, RecoveryError> {
        if !self.recovery_ready
            || self.poll().map_err(|_| RecoveryError::Unavailable)?
                != Step::RestoreAndRequireRestart
        {
            return Err(RecoveryError::OwnerNotAuthorized);
        }
        let intent = self.watch.restart_mode();
        recover_all_with(
            self.owner,
            directory,
            |_| {},
            |lease| {
                WindowsAccessibility::open(lease.directory().to_path_buf(), lease)
                    .and_then(|store| store.recover(&self.parent, self.owner.generation))
                    .map_err(|_| RecoveryError::Unavailable)
            },
            |lease| additional(lease, intent),
        )
    }
}

#[cfg(test)]
fn recover_all(
    owner: Owner,
    directory: &Path,
    configure: impl FnOnce(&mut WindowsPolicyJournal),
    accessibility: impl FnOnce(&ApplicationLease) -> Result<(), RecoveryError>,
) -> Result<RestoreReport, RecoveryError> {
    recover_all_with(owner, directory, configure, accessibility, |_| Ok(()))
}

fn recover_all_with(
    owner: Owner,
    directory: &Path,
    configure: impl FnOnce(&mut WindowsPolicyJournal),
    accessibility: impl FnOnce(&ApplicationLease) -> Result<(), RecoveryError>,
    additional: impl FnOnce(&ApplicationLease) -> Result<(), RecoveryError>,
) -> Result<RestoreReport, RecoveryError> {
    let lease = ApplicationLease::acquire(directory).map_err(|_| RecoveryError::Unavailable)?;
    let additional = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| additional(&lease)))
        .unwrap_or(Err(RecoveryError::Unavailable));
    let policy = (|| {
        let mut journal = WindowsPolicyJournal::open(lease.directory().join(JOURNAL_FILE), &lease)?;
        configure(&mut journal);
        let report = journal.restore(owner)?;
        if report.remaining == 0 {
            journal.restore_legacy()?;
        }
        Ok(report)
    })();
    let accessibility = accessibility(&lease);
    match (policy, accessibility, additional) {
        (Ok(report), Ok(()), Ok(())) => Ok(report),
        (Err(error), _, _) | (_, Err(error), _) | (_, _, Err(error)) => Err(error),
    }
}

#[cfg(test)]
fn recover(
    owner: Owner,
    directory: &Path,
    configure: impl FnOnce(&mut WindowsPolicyJournal),
) -> Result<RestoreReport, RecoveryError> {
    recover_all(owner, directory, configure, |_| Ok(()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fp_core::recovery::Policy;
    use fp_core::watchdog::RELEASE_BYTE;
    use rand_core::{OsRng, RngCore};
    use std::fs::File;
    use std::io::Write;
    use std::os::windows::io::FromRawHandle;
    use std::path::PathBuf;
    use std::process::{Child, Command, Stdio};
    use windows_sys::Win32::System::Pipes::CreatePipe;
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteTreeW};

    /// The owner children are whole test-binary processes that take a lease and write fifteen policy values with
    /// write-through; started together with the other parallel tests their readiness took longer than its wait on a
    /// loaded runner. One owner process at a time keeps that start-up cost out of the other owner tests.
    static ONE_OWNER: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct ChildGuard(
        Child,
        #[allow(dead_code)] std::sync::MutexGuard<'static, ()>,
    );

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    struct Fixture {
        directory: PathBuf,
        registry: String,
    }

    impl Fixture {
        fn new() -> Self {
            let id = format!("{}-{}", std::process::id(), OsRng.next_u64());
            let directory = std::env::temp_dir().join(format!("fairplay-watchdog-{id}"));
            std::fs::create_dir(&directory).unwrap();
            Self {
                directory,
                registry: format!("Software\\FairPlayRustTests\\Watchdog\\{id}"),
            }
        }

        fn child(&self) -> ChildGuard {
            let one = ONE_OWNER
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let log = File::create(self.directory.join("owner.log")).unwrap();
            ChildGuard(
                Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "watchdog::tests::watchdog_owner_process",
                        "--nocapture",
                    ])
                    .env("FAIRPLAY_WATCHDOG_TEST_DIRECTORY", &self.directory)
                    .env("FAIRPLAY_WATCHDOG_TEST_REGISTRY", &self.registry)
                    .stdin(Stdio::null())
                    .stdout(log.try_clone().unwrap())
                    .stderr(log)
                    .spawn()
                    .unwrap(),
                one,
            )
        }

        fn await_owner(&self, child: &mut ChildGuard) -> Owner {
            let start = Instant::now();
            while !self.directory.join("owner-ready").exists() {
                assert!(
                    start.elapsed() < Duration::from_secs(10),
                    "watchdog test owner readiness timed out; owner output: {}",
                    std::fs::read_to_string(self.directory.join("owner.log")).unwrap_or_default()
                );
                assert!(
                    child.0.try_wait().unwrap().is_none(),
                    "watchdog test owner exited early"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            let identity = ProcessWatch::open(child.0.id()).unwrap().identity();
            Owner {
                pid: identity.pid(),
                creation_filetime: identity.creation_filetime(),
                generation: 71,
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let path: Vec<u16> = self.registry.encode_utf16().chain(Some(0)).collect();
            unsafe {
                RegDeleteTreeW(HKEY_CURRENT_USER, path.as_ptr());
            }
            let _ = std::fs::remove_dir_all(&self.directory);
        }
    }

    fn pipe() -> (ReleasePipe, File) {
        let mut read = null_mut();
        let mut write = null_mut();
        assert_ne!(
            unsafe { CreatePipe(&mut read, &mut write, std::ptr::null(), 0) },
            0
        );
        let read = unsafe { OwnedHandle::from_raw_handle(read) };
        let write = unsafe { File::from_raw_handle(write) };
        (ReleasePipe::new(read).unwrap(), write)
    }

    #[test]
    fn watchdog_owner_process() {
        let Some(directory) = std::env::var_os("FAIRPLAY_WATCHDOG_TEST_DIRECTORY") else {
            return;
        };
        let directory = PathBuf::from(directory);
        let registry = std::env::var("FAIRPLAY_WATCHDOG_TEST_REGISTRY").unwrap();
        assert!(registry.starts_with("Software\\FairPlayRustTests\\Watchdog\\"));
        let lease = ApplicationLease::acquire(&directory).unwrap();
        let mut journal = WindowsPolicyJournal::open(directory.join(JOURNAL_FILE), &lease).unwrap();
        journal.set_test_root(registry);
        let (_, report) = journal.apply(71, &Policy::ALL).unwrap();
        assert_eq!(report.failed, 0);
        assert_eq!(report.applied, 15);
        WindowsAccessibility::open(directory.clone(), &lease)
            .unwrap()
            .disable_test(
                71,
                &mut FakeHotkeys {
                    values: [true, false, true],
                    fail_filter: false,
                },
            )
            .unwrap();
        std::fs::write(directory.join("owner-ready"), b"ready").unwrap();
        std::thread::sleep(Duration::from_secs(30));
    }

    struct FakeHotkeys {
        values: [bool; 3],
        fail_filter: bool,
    }

    impl fp_core::accessibility::Hotkeys for FakeHotkeys {
        fn read(
            &mut self,
            feature: fp_core::accessibility::Feature,
        ) -> Result<bool, fp_core::accessibility::Error> {
            Ok(self.values[feature as usize])
        }
        fn set(
            &mut self,
            feature: fp_core::accessibility::Feature,
            active: bool,
        ) -> Result<(), fp_core::accessibility::Error> {
            if self.fail_filter && feature == fp_core::accessibility::Feature::Filter {
                return Err(fp_core::accessibility::Error::Effect);
            }
            self.values[feature as usize] = active;
            Ok(())
        }
    }

    #[test]
    fn policy_and_accessibility_failures_are_independent_and_never_report_combined_success() {
        let fixture = Fixture::new();
        let mut child = fixture.child();
        let owner = fixture.await_owner(&mut child);
        let held = ProcessWatch::open(child.0.id()).unwrap();
        child.0.kill().unwrap();
        child.0.wait().unwrap();
        let path = fixture.directory.join(JOURNAL_FILE);
        let original = std::fs::read(&path).unwrap();
        std::fs::write(&path, b"broken-policy-journal").unwrap();
        let mut backend = FakeHotkeys {
            values: [false; 3],
            fail_filter: true,
        };
        let recover_extra = |lease: &ApplicationLease, backend: &mut FakeHotkeys| {
            WindowsAccessibility::open(lease.directory().to_path_buf(), lease)
                .unwrap()
                .recover_test(&held, owner.generation, backend)
                .map_err(|_| RecoveryError::Unavailable)
        };
        assert!(
            recover_all(
                owner,
                &fixture.directory,
                |journal| journal.set_test_root(fixture.registry.clone()),
                |lease| recover_extra(lease, &mut backend)
            )
            .is_err()
        );
        assert_eq!(backend.values, [true, false, true]);
        assert_eq!(std::fs::read(&path).unwrap(), b"broken-policy-journal");
        std::fs::write(&path, original).unwrap();
        assert!(
            recover_all(
                owner,
                &fixture.directory,
                |journal| journal.set_test_root(fixture.registry.clone()),
                |lease| recover_extra(lease, &mut backend)
            )
            .is_err()
        );
        assert_eq!(
            recover(owner, &fixture.directory, |journal| journal
                .set_test_root(fixture.registry.clone()))
            .unwrap()
            .remaining,
            0
        );
        let lease = ApplicationLease::acquire(&fixture.directory).unwrap();
        let store = WindowsAccessibility::open(fixture.directory.clone(), &lease).unwrap();
        assert_eq!(
            store.pending().unwrap().unwrap().pending(),
            [false, true, false]
        );
        drop(store);
        drop(lease);
        backend.fail_filter = false;
        assert_eq!(
            recover_all(
                owner,
                &fixture.directory,
                |journal| journal.set_test_root(fixture.registry.clone()),
                |lease| recover_extra(lease, &mut backend)
            )
            .unwrap()
            .remaining,
            0
        );
        let lease = ApplicationLease::acquire(&fixture.directory).unwrap();
        assert!(
            WindowsAccessibility::open(fixture.directory.clone(), &lease)
                .unwrap()
                .pending()
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn anonymous_pipe_release_is_not_confused_with_empty_closed_or_wrong_bytes() {
        let (mut pipe, mut write) = pipe();
        let mut watch = NativeWatch::default();
        pipe.poll(&mut watch).unwrap();
        assert_eq!(watch.step(ParentState::Alive), Step::Watch);
        write.write_all(&[1, 2, 0x51, 0x53]).unwrap();
        pipe.poll(&mut watch).unwrap();
        assert_eq!(watch.step(ParentState::Alive), Step::Watch);
        drop(write);
        pipe.poll(&mut watch).unwrap();
        assert_eq!(watch.step(ParentState::Alive), Step::WatchWithoutChannel);
        assert_eq!(
            watch.step(ParentState::Dead),
            Step::RestoreAndRequireRestart
        );
        let (mut pipe, mut write) = self::pipe();
        write.write_all(&[1, RELEASE_BYTE, 2]).unwrap();
        drop(write);
        let mut watch = NativeWatch::default();
        pipe.poll(&mut watch).unwrap();
        assert_eq!(watch.step(ParentState::Dead), Step::Released);
    }

    #[test]
    fn files_cannot_be_release_channels() {
        let fixture = Fixture::new();
        let file = File::create(fixture.directory.join("not-a-pipe")).unwrap();
        assert!(ReleasePipe::new(file.into()).is_err());
    }

    #[test]
    fn pipe_write_ends_and_disconnected_inputs_are_refused_before_readiness() {
        let mut read = null_mut();
        let mut write = null_mut();
        assert_ne!(
            unsafe { CreatePipe(&mut read, &mut write, std::ptr::null(), 0) },
            0
        );
        let read = unsafe { OwnedHandle::from_raw_handle(read) };
        let write = unsafe { OwnedHandle::from_raw_handle(write) };
        assert!(ReleasePipe::new(write).is_err());
        assert!(ReleasePipe::new(read).is_err());
    }

    #[test]
    fn parent_identity_is_creation_bound_and_clean_release_never_restores() {
        let fixture = Fixture::new();
        let no_journal = Fixture::new();
        let mut child = fixture.child();
        let owner = fixture.await_owner(&mut child);
        let (read, write) = pipe();
        assert!(
            ParentMonitor::attach(
                Owner {
                    creation_filetime: owner.creation_filetime + 1,
                    ..owner
                },
                read
            )
            .is_err()
        );
        drop(write);
        let (read, mut write) = pipe();
        let mut monitor = ParentMonitor::attach(owner, read).unwrap();
        let helper = ProcessWatch::current().unwrap().identity();
        assert!(monitor.readiness().unwrap().matches(
            owner,
            helper.pid(),
            helper.creation_filetime()
        ));
        assert_eq!(monitor.poll().unwrap(), Step::Watch);
        assert_eq!(
            monitor.recover_with(&no_journal.directory, |_| panic!("live owner recovery")),
            Err(RecoveryError::OwnerNotAuthorized)
        );
        write.write_all(&[RELEASE_BYTE]).unwrap();
        assert_eq!(monitor.poll().unwrap(), Step::Released);
        child.0.kill().unwrap();
        child.0.wait().unwrap();
        assert_eq!(
            monitor.recover(&no_journal.directory),
            Err(RecoveryError::OwnerNotAuthorized)
        );
        assert_eq!(
            recover(owner, &fixture.directory, |journal| journal
                .set_test_root(fixture.registry.clone()))
            .unwrap()
            .remaining,
            0
        );
    }

    #[test]
    fn killed_owner_restores_only_its_generation_after_shared_lease_is_available() {
        let fixture = Fixture::new();
        let mut child = fixture.child();
        let owner = fixture.await_owner(&mut child);
        let (read, write) = pipe();
        let mut monitor = ParentMonitor::attach(owner, read).unwrap();
        drop(write);
        assert_eq!(monitor.poll().unwrap(), Step::WatchWithoutChannel);
        assert!(
            recover(owner, &fixture.directory, |journal| journal
                .set_test_root(fixture.registry.clone()))
            .is_err()
        );
        child.0.kill().unwrap();
        child.0.wait().unwrap();
        let start = Instant::now();
        while monitor.poll().unwrap() != Step::RestoreAndRequireRestart {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            recover(
                Owner {
                    generation: owner.generation + 1,
                    ..owner
                },
                &fixture.directory,
                |journal| journal.set_test_root(fixture.registry.clone())
            ),
            Err(RecoveryError::OwnerMismatch)
        );
        let blocker = ApplicationLease::acquire(&fixture.directory).unwrap();
        assert!(
            recover(owner, &fixture.directory, |journal| journal
                .set_test_root(fixture.registry.clone()))
            .is_err()
        );
        drop(blocker);
        assert_eq!(
            recover(owner, &fixture.directory, |journal| journal
                .set_test_root(fixture.registry.clone()))
            .unwrap(),
            RestoreReport {
                restored: 15,
                remaining: 0
            }
        );
        assert_eq!(
            recover(owner, &fixture.directory, |journal| journal
                .set_test_root(fixture.registry.clone()))
            .unwrap(),
            RestoreReport {
                restored: 0,
                remaining: 0
            }
        );
    }

    #[test]
    fn direct_recovery_requires_polled_grace_and_drains_release_again_before_effects() {
        let fixture = Fixture::new();
        let no_journal = Fixture::new();
        let mut child = fixture.child();
        let owner = fixture.await_owner(&mut child);
        let (read, mut write) = pipe();
        let mut monitor = ParentMonitor::attach(owner, read).unwrap();
        child.0.kill().unwrap();
        child.0.wait().unwrap();
        assert_eq!(
            monitor.recover(&no_journal.directory),
            Err(RecoveryError::OwnerNotAuthorized)
        );
        assert_eq!(monitor.poll().unwrap(), Step::Watch);
        assert_eq!(
            monitor.recover(&no_journal.directory),
            Err(RecoveryError::OwnerNotAuthorized)
        );
        let start = Instant::now();
        while monitor.poll().unwrap() != Step::RestoreAndRequireRestart {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(10));
        }
        write.write_all(&[RELEASE_BYTE]).unwrap();
        assert_eq!(
            monitor.recover(&no_journal.directory),
            Err(RecoveryError::OwnerNotAuthorized)
        );
        assert_eq!(std::fs::read_dir(&no_journal.directory).unwrap().count(), 0);
        recover(owner, &fixture.directory, |journal| {
            journal.set_test_root(fixture.registry.clone())
        })
        .unwrap();
    }

    #[test]
    fn additional_recovery_is_exclusive_and_failures_do_not_skip_other_journals() {
        let fixture = Fixture::new();
        let mut child = fixture.child();
        let owner = fixture.await_owner(&mut child);
        child.0.kill().unwrap();
        child.0.wait().unwrap();
        let path = fixture.directory.join(JOURNAL_FILE);
        let original = std::fs::read(&path).unwrap();
        std::fs::write(&path, b"corrupt").unwrap();
        let additional_ran = std::cell::Cell::new(false);
        assert!(
            recover_all_with(
                owner,
                &fixture.directory,
                |journal| journal.set_test_root(fixture.registry.clone()),
                |_| Ok(()),
                |lease| {
                    additional_ran.set(true);
                    assert_eq!(
                        lease.directory(),
                        std::fs::canonicalize(&fixture.directory).unwrap()
                    );
                    assert!(ApplicationLease::acquire(&fixture.directory).is_err());
                    Ok(())
                }
            )
            .is_err()
        );
        assert!(additional_ran.get());
        std::fs::write(&path, original).unwrap();
        let accessibility_ran = std::cell::Cell::new(false);
        assert!(
            recover_all_with(
                owner,
                &fixture.directory,
                |journal| journal.set_test_root(fixture.registry.clone()),
                |_| {
                    accessibility_ran.set(true);
                    Ok(())
                },
                |_| panic!("injected shell recovery failure")
            )
            .is_err()
        );
        assert!(accessibility_ran.get());
        assert_eq!(
            recover(owner, &fixture.directory, |journal| journal
                .set_test_root(fixture.registry.clone()))
            .unwrap()
            .remaining,
            0
        );
        let blocker = ApplicationLease::acquire(&fixture.directory).unwrap();
        let forbidden = std::cell::Cell::new(false);
        assert!(
            recover_all_with(
                owner,
                &fixture.directory,
                |_| {},
                |_| Ok(()),
                |_| {
                    forbidden.set(true);
                    Ok(())
                }
            )
            .is_err()
        );
        assert!(!forbidden.get());
        drop(blocker);
    }
}
