use crate::process_observation::{self, ProcessDetails};
use crate::runtime::{ApplicationLease, ProcessIdentity, ProcessWatch};
use fp_core::process_consent::{ProcessConsent, ProcessId, ProcessMove};
use fp_core::process_policy::{self, AllowedApps, DevelopmentKeeps};
use fp_core::process_trust::Identity;
use std::collections::{BTreeMap, BTreeSet};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::Security::{
    EqualSid, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_ENUMERATE, DESKTOP_READOBJECTS, EnumDesktopWindows, OpenDesktopW,
};
use windows_sys::Win32::System::Threading::{OpenProcessToken, TerminateProcess};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, PostMessageW, WM_CLOSE,
};
use windows_sys::core::w;

const GRACE: Duration = Duration::from_secs(3);
const MAX_TARGETS: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectError {
    Inactive,
    Stale,
    Unavailable,
    Changed,
    Excluded,
    Limit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectOutcome {
    Kept,
    KeptByConsent,
    Asked { posted: usize, failed: usize },
    Waiting { milliseconds: u64 },
    Exited,
    TerminationRequested,
}

#[derive(Default)]
pub struct EffectPolicy {
    pub teacher: AllowedApps,
    pub extra_keep: Vec<String>,
    pub development: Option<DevelopmentKeeps>,
    pub include_default_desktop: bool,
}

struct Context {
    policy: EffectPolicy,
    consent: ProcessConsent,
}

pub struct ProcessPermit {
    owner: Arc<()>,
    generation: u64,
    process: ProcessWatch,
    movement: ProcessMove,
}

pub struct ProcessEffects<'a> {
    lease: &'a ApplicationLease,
    owner: Arc<()>,
    generation: u64,
    context: Option<Context>,
    asked: BTreeMap<(u32, u64), Instant>,
}

impl<'a> ProcessEffects<'a> {
    pub fn new(lease: &'a ApplicationLease) -> Self {
        Self {
            lease,
            owner: Arc::new(()),
            generation: 0,
            context: None,
            asked: BTreeMap::new(),
        }
    }

    pub fn begin_lock(
        &mut self,
        policy: EffectPolicy,
        consent: ProcessConsent,
    ) -> Result<(), EffectError> {
        if policy.extra_keep.len() > 256 || policy.extra_keep.iter().any(|name| name.len() > 128) {
            return Err(EffectError::Limit);
        }
        self.end_lock()?;
        self.context = Some(Context { policy, consent });
        Ok(())
    }

    pub fn end_lock(&mut self) -> Result<(), EffectError> {
        self.context = None;
        self.asked.clear();
        self.generation = self.generation.checked_add(1).ok_or(EffectError::Limit)?;
        Ok(())
    }

    pub fn prepare(&self, identity: ProcessIdentity) -> Result<ProcessPermit, EffectError> {
        let process = ProcessWatch::open_matching(identity).map_err(|_| EffectError::Changed)?;
        let movement = self.assess(identity)?;
        if process.has_exited().map_err(|_| EffectError::Unavailable)? {
            return Err(EffectError::Changed);
        }
        Ok(ProcessPermit {
            owner: Arc::clone(&self.owner),
            generation: self.generation,
            process,
            movement,
        })
    }

    pub fn apply(&mut self, permit: ProcessPermit) -> Result<EffectOutcome, EffectError> {
        if !Arc::ptr_eq(&self.owner, &permit.owner) || self.generation != permit.generation {
            return Err(EffectError::Stale);
        }
        if self.context.is_none() {
            return Err(EffectError::Inactive);
        }
        if permit
            .process
            .has_exited()
            .map_err(|_| EffectError::Unavailable)?
        {
            return Ok(EffectOutcome::Exited);
        }
        let identity = permit.process.identity();
        if self.assess(identity)? != permit.movement {
            return Err(EffectError::Changed);
        }
        match permit.movement {
            ProcessMove::Leave => return Ok(EffectOutcome::Kept),
            ProcessMove::KeptOpen => return Ok(EffectOutcome::KeptByConsent),
            ProcessMove::Kill => return self.terminate(identity, ProcessMove::Kill),
            ProcessMove::AskToClose => {}
        }
        let key = (identity.pid(), identity.creation_filetime());
        if let Some(started) = self.asked.get(&key) {
            let elapsed = started.elapsed();
            if elapsed < GRACE {
                return Ok(EffectOutcome::Waiting {
                    milliseconds: (GRACE - elapsed).as_millis().try_into().unwrap_or(3000),
                });
            }
            if !self
                .context
                .as_ref()
                .ok_or(EffectError::Inactive)?
                .consent
                .may_force_quit()
            {
                return Ok(EffectOutcome::KeptByConsent);
            }
            return self.terminate(identity, ProcessMove::AskToClose);
        }
        if self.asked.len() == MAX_TARGETS {
            return Err(EffectError::Limit);
        }
        let context = self.context.as_ref().ok_or(EffectError::Inactive)?;
        let windows = direct_windows(identity.pid(), context.policy.include_default_desktop)?;
        if windows.is_empty() {
            return Err(EffectError::Excluded);
        }
        let mut posted = 0;
        let mut failed = 0;
        for handle in windows {
            if self.assess(identity)? != ProcessMove::AskToClose {
                return Err(EffectError::Changed);
            }
            let hwnd = handle as HWND;
            let mut owner = 0;
            if unsafe { GetWindowThreadProcessId(hwnd, &mut owner) } == 0
                || owner != identity.pid()
                || !process_observation::is_app_window(hwnd)
                || permit
                    .process
                    .has_exited()
                    .map_err(|_| EffectError::Unavailable)?
            {
                failed += 1;
                continue;
            }
            if unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) } == 0 {
                failed += 1;
            } else {
                if posted == 0 {
                    self.asked.insert(key, Instant::now());
                }
                posted += 1;
            }
        }
        Ok(EffectOutcome::Asked { posted, failed })
    }

    fn assess(&self, identity: ProcessIdentity) -> Result<ProcessMove, EffectError> {
        let context = self.context.as_ref().ok_or(EffectError::Inactive)?;
        if identity.pid() == self.lease.owner().pid() {
            return Err(EffectError::Excluded);
        }
        let rows =
            process_observation::snapshot_processes().map_err(|_| EffectError::Unavailable)?;
        let row = rows
            .iter()
            .find(|row| row.pid == identity.pid())
            .cloned()
            .ok_or(EffectError::Changed)?;
        let details =
            process_observation::inspect_process(&row).map_err(|_| EffectError::Unavailable)?;
        if details.identity != identity {
            return Err(EffectError::Changed);
        }
        self.same_session(&details)?;
        let process = ProcessWatch::open_matching(identity).map_err(|_| EffectError::Changed)?;
        same_user(&process)?;
        let windows =
            process_observation::visible_window_owners(context.policy.include_default_desktop)
                .map_err(|_| EffectError::Unavailable)?;
        let original = details
            .version
            .as_ref()
            .map_err(|_| EffectError::Unavailable)?
            .as_ref()
            .and_then(|version| version.original_name.as_deref());
        let extra: Vec<_> = context
            .policy
            .extra_keep
            .iter()
            .map(String::as_str)
            .collect();
        let action = process_policy::decide(
            &row.executable_name,
            original,
            windows.contains(&identity.pid()),
            &context.policy.teacher,
            &extra,
            context.policy.development.as_ref(),
            Identity {
                trust: crate::process_trust::trust_of(&details, &row, &rows),
                // the pre-lock question and the consent actions never treat a background process as new
                newcomer: false,
            },
        );
        let started_ticks = identity
            .legacy_ticks()
            .and_then(|ticks| u64::try_from(ticks).ok())
            .ok_or(EffectError::Changed)?;
        Ok(context.consent.decide(
            action,
            ProcessId {
                pid: identity.pid(),
                started_ticks,
            },
        ))
    }

    fn same_session(&self, details: &ProcessDetails) -> Result<(), EffectError> {
        let mut current = 0;
        if unsafe { ProcessIdToSessionId(self.lease.owner().pid(), &mut current) } == 0 {
            return Err(EffectError::Unavailable);
        }
        if current != details.session_id {
            return Err(EffectError::Excluded);
        }
        Ok(())
    }

    fn terminate(
        &self,
        identity: ProcessIdentity,
        expected: ProcessMove,
    ) -> Result<EffectOutcome, EffectError> {
        let handle =
            ProcessWatch::open_for_termination(identity).map_err(|_| EffectError::Unavailable)?;
        if self.assess(identity)? != expected
            || !self
                .context
                .as_ref()
                .ok_or(EffectError::Inactive)?
                .consent
                .may_force_quit()
        {
            return Err(EffectError::Changed);
        }
        if handle.has_exited().map_err(|_| EffectError::Unavailable)? {
            return Ok(EffectOutcome::Exited);
        }
        same_user(&handle)?;
        if unsafe { TerminateProcess(handle.raw_handle(), 1) } == 0 {
            return Err(EffectError::Unavailable);
        }
        Ok(EffectOutcome::TerminationRequested)
    }
}

pub fn request_close(
    identity: ProcessIdentity,
    include_default: bool,
) -> Result<usize, EffectError> {
    if identity.pid() == std::process::id() {
        return Err(EffectError::Excluded);
    }
    let process = ProcessWatch::open_matching(identity).map_err(|_| EffectError::Changed)?;
    verify_current_user_session(&process)?;
    let windows = direct_windows(identity.pid(), include_default)?;
    let mut posted = 0;
    for window in windows {
        let hwnd = window as HWND;
        let mut owner = 0;
        if process.has_exited().map_err(|_| EffectError::Unavailable)? {
            return Ok(posted);
        }
        if unsafe { GetWindowThreadProcessId(hwnd, &mut owner) } == 0
            || owner != identity.pid()
            || !process_observation::is_app_window(hwnd)
        {
            continue;
        }
        if unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) } != 0 {
            posted += 1;
        }
    }
    Ok(posted)
}

pub fn verify_current_user_session(process: &ProcessWatch) -> Result<(), EffectError> {
    same_user(process)?;
    let mut target_session = 0;
    let mut own_session = 0;
    if unsafe { ProcessIdToSessionId(process.identity().pid(), &mut target_session) } == 0
        || unsafe { ProcessIdToSessionId(std::process::id(), &mut own_session) } == 0
        || target_session != own_session
    {
        return Err(EffectError::Excluded);
    }
    Ok(())
}

fn same_user(process: &ProcessWatch) -> Result<(), EffectError> {
    fn token(process: &ProcessWatch) -> Result<OwnedHandle, EffectError> {
        let mut raw = std::ptr::null_mut();
        if unsafe { OpenProcessToken(process.raw_handle(), TOKEN_QUERY, &mut raw) } == 0 {
            return Err(EffectError::Unavailable);
        }
        Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
    }
    fn user(
        token: &OwnedHandle,
        buffer: &mut [usize; 128],
    ) -> Result<*mut std::ffi::c_void, EffectError> {
        let mut needed = 0;
        if unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                buffer.as_mut_ptr().cast(),
                std::mem::size_of_val(buffer) as u32,
                &mut needed,
            )
        } == 0
            || (needed as usize) < std::mem::size_of::<TOKEN_USER>()
            || needed as usize > std::mem::size_of_val(buffer)
        {
            return Err(EffectError::Unavailable);
        }
        let pointer = unsafe { buffer.as_ptr().cast::<TOKEN_USER>().read() }
            .User
            .Sid;
        bounded_sid(buffer, needed as usize, pointer)
    }
    let current = ProcessWatch::current().map_err(|_| EffectError::Unavailable)?;
    let left = token(process)?;
    let right = token(&current)?;
    let mut left_buffer = [0; 128];
    let mut right_buffer = [0; 128];
    let left = user(&left, &mut left_buffer)?;
    let right = user(&right, &mut right_buffer)?;
    if unsafe { EqualSid(left, right) } == 0 {
        Err(EffectError::Excluded)
    } else {
        Ok(())
    }
}

fn bounded_sid(
    buffer: &[usize],
    reported: usize,
    pointer: *mut std::ffi::c_void,
) -> Result<*mut std::ffi::c_void, EffectError> {
    let base = buffer.as_ptr() as usize;
    let allocation = std::mem::size_of_val(buffer);
    let offset = (pointer as usize)
        .checked_sub(base)
        .ok_or(EffectError::Unavailable)?;
    if reported > allocation
        || offset < std::mem::size_of::<TOKEN_USER>()
        || !(pointer as usize).is_multiple_of(std::mem::align_of::<u32>())
        || offset.checked_add(8).is_none_or(|end| end > reported)
    {
        return Err(EffectError::Unavailable);
    }
    let pointer = unsafe { buffer.as_ptr().cast::<u8>().add(offset) };
    let header = unsafe { std::slice::from_raw_parts(pointer, 8) };
    let length = 8 + usize::from(header[1]) * 4;
    if header[0] != 1
        || header[1] > 15
        || offset.checked_add(length).is_none_or(|end| end > reported)
    {
        return Err(EffectError::Unavailable);
    }
    Ok(pointer.cast_mut().cast())
}

struct WindowScan {
    pid: u32,
    visits: usize,
    handles: BTreeSet<usize>,
    failed: bool,
}

fn direct_windows(pid: u32, include_default: bool) -> Result<BTreeSet<usize>, EffectError> {
    let mut scan = WindowScan {
        pid,
        visits: 0,
        handles: BTreeSet::new(),
        failed: false,
    };
    let pointer = std::ptr::from_mut(&mut scan) as LPARAM;
    if unsafe { EnumWindows(Some(window_callback), pointer) } == 0 || scan.failed {
        return Err(EffectError::Unavailable);
    }
    if include_default {
        let desktop =
            unsafe { OpenDesktopW(w!("Default"), 0, 0, DESKTOP_ENUMERATE | DESKTOP_READOBJECTS) };
        if desktop.is_null() {
            return Err(EffectError::Unavailable);
        }
        let result = unsafe { EnumDesktopWindows(desktop, Some(window_callback), pointer) };
        unsafe { CloseDesktop(desktop) };
        if result == 0 || scan.failed {
            return Err(EffectError::Unavailable);
        }
    }
    Ok(scan.handles)
}

unsafe extern "system" fn window_callback(hwnd: HWND, parameter: LPARAM) -> i32 {
    let scan = unsafe { &mut *(parameter as *mut WindowScan) };
    let result = catch_unwind(AssertUnwindSafe(|| {
        scan.visits += 1;
        if scan.visits > 8192 {
            return false;
        }
        let mut pid = 0;
        if unsafe { GetWindowThreadProcessId(hwnd, &mut pid) } != 0
            && pid == scan.pid
            && process_observation::is_app_window(hwnd)
        {
            if scan.handles.len() >= 256 {
                return false;
            }
            scan.handles.insert(hwnd as usize);
        }
        true
    }));
    if matches!(result, Ok(true)) {
        1
    } else {
        scan.failed = true;
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fp_core::process_consent::{ClosePolicy, PreLockChoice};
    use rand_core::{OsRng, RngCore};
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, MSG,
        PostQuitMessage, RegisterClassW, SetTimer, WM_DESTROY, WM_TIMER, WNDCLASSW,
        WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_POPUP, WS_VISIBLE,
    };

    static IGNORE_CLOSE: AtomicBool = AtomicBool::new(false);

    struct Fixture {
        folder: PathBuf,
        child: Option<Child>,
    }

    impl Fixture {
        fn new() -> Self {
            let folder = std::env::temp_dir().join(format!(
                "fairplay-process-effects-{}-{}",
                std::process::id(),
                OsRng.next_u64()
            ));
            std::fs::create_dir(&folder).unwrap();
            Self {
                folder,
                child: None,
            }
        }

        fn spawn(&mut self, mode: &str) -> ProcessIdentity {
            let executable = if mode == "deny" {
                let destination = self.folder.join("anydesk.exe");
                std::fs::copy(std::env::current_exe().unwrap(), &destination).unwrap();
                destination
            } else {
                std::env::current_exe().unwrap()
            };
            let child = Command::new(executable)
                .args([
                    "--exact",
                    "process_effects::tests::owned_fixture_process",
                    "--nocapture",
                ])
                .env(
                    "FP_PROCESS_EFFECT_FIXTURE_MODE",
                    if mode == "deny" { "ignore" } else { mode },
                )
                .env("FP_PROCESS_EFFECT_FIXTURE_ROOT", &self.folder)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .unwrap();
            let pid = child.id();
            self.child = Some(child);
            let deadline = Instant::now() + Duration::from_secs(10);
            while !self.folder.join("ready").exists() {
                assert!(
                    Instant::now() < deadline,
                    "owned process fixture did not become ready"
                );
                assert!(self.child.as_mut().unwrap().try_wait().unwrap().is_none());
                std::thread::sleep(Duration::from_millis(20));
            }
            ProcessWatch::open(pid).unwrap().identity()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            if let Some(child) = &mut self.child {
                let _ = child.kill();
                let _ = child.wait();
            }
            let _ = std::fs::remove_dir_all(&self.folder);
        }
    }

    unsafe extern "system" fn fixture_window(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if message == WM_CLOSE && IGNORE_CLOSE.load(Ordering::SeqCst) {
            return 0;
        }
        if message == WM_TIMER {
            unsafe { DestroyWindow(hwnd) };
            return 0;
        }
        if message == WM_DESTROY {
            unsafe { PostQuitMessage(0) };
            return 0;
        }
        unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
    }

    #[test]
    fn owned_fixture_process() {
        let Ok(mode) = std::env::var("FP_PROCESS_EFFECT_FIXTURE_MODE") else {
            return;
        };
        assert!(matches!(mode.as_str(), "close" | "ignore"));
        let root = PathBuf::from(std::env::var_os("FP_PROCESS_EFFECT_FIXTURE_ROOT").unwrap());
        assert!(root.is_dir());
        IGNORE_CLOSE.store(mode == "ignore", Ordering::SeqCst);
        let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
        let class = WNDCLASSW {
            lpfnWndProc: Some(fixture_window),
            hInstance: instance,
            lpszClassName: w!("FairPlayOwnedProcessEffectFixture"),
            ..Default::default()
        };
        assert_ne!(unsafe { RegisterClassW(&class) }, 0);
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_APPWINDOW | WS_EX_NOACTIVATE,
                class.lpszClassName,
                w!("Owned test fixture"),
                WS_POPUP | WS_VISIBLE,
                -30_000,
                -30_000,
                100,
                100,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                instance,
                std::ptr::null(),
            )
        };
        assert!(!hwnd.is_null());
        assert_ne!(unsafe { SetTimer(hwnd, 1, 20_000, None) }, 0);
        std::fs::write(root.join("ready"), b"ready").unwrap();
        let mut message = MSG::default();
        loop {
            let result = unsafe { GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) };
            assert_ne!(result, -1);
            if result == 0 {
                break;
            }
            unsafe { DispatchMessageW(&message) };
        }
    }

    #[test]
    fn actual_wm_close_exits_only_owned_child_and_permits_are_instance_bound() {
        let mut fixture = Fixture::new();
        let identity = fixture.spawn("close");
        let watch = ProcessWatch::open_matching(identity).unwrap();
        let lease = ApplicationLease::acquire(&fixture.folder).unwrap();
        let mut effects = ProcessEffects::new(&lease);
        assert!(matches!(
            effects.prepare(identity),
            Err(EffectError::Inactive)
        ));
        effects
            .begin_lock(EffectPolicy::default(), ProcessConsent::default())
            .unwrap();
        assert!(matches!(
            effects.prepare(lease.owner()),
            Err(EffectError::Excluded)
        ));
        let foreign = effects.prepare(identity).unwrap();
        let mut other = ProcessEffects::new(&lease);
        other
            .begin_lock(EffectPolicy::default(), ProcessConsent::default())
            .unwrap();
        assert_eq!(other.apply(foreign), Err(EffectError::Stale));
        let permit = effects.prepare(identity).unwrap();
        assert!(matches!(
            effects.apply(permit),
            Ok(EffectOutcome::Asked {
                posted: 1,
                failed: 0
            })
        ));
        assert!(watch.wait_for_exit(Duration::from_secs(3)).unwrap());
    }

    #[test]
    fn dku_force_requires_elapsed_grace_and_fresh_policy_for_owned_child() {
        let mut fixture = Fixture::new();
        let identity = fixture.spawn("ignore");
        let watch = ProcessWatch::open_matching(identity).unwrap();
        let lease = ApplicationLease::acquire(&fixture.folder).unwrap();
        let mut effects = ProcessEffects::new(&lease);
        effects
            .begin_lock(EffectPolicy::default(), ProcessConsent::default())
            .unwrap();
        let stale = effects.prepare(identity).unwrap();
        effects.end_lock().unwrap();
        assert_eq!(effects.apply(stale), Err(EffectError::Stale));
        effects
            .begin_lock(EffectPolicy::default(), ProcessConsent::default())
            .unwrap();
        let permit = effects.prepare(identity).unwrap();
        assert!(matches!(
            effects.apply(permit),
            Ok(EffectOutcome::Asked { posted: 1, .. })
        ));
        let permit = effects.prepare(identity).unwrap();
        assert!(matches!(
            effects.apply(permit),
            Ok(EffectOutcome::Waiting { .. })
        ));
        assert!(!watch.has_exited().unwrap());
        std::thread::sleep(GRACE + Duration::from_millis(100));
        let permit = effects.prepare(identity).unwrap();
        assert_eq!(
            effects.apply(permit),
            Ok(EffectOutcome::TerminationRequested)
        );
        assert!(watch.wait_for_exit(Duration::from_secs(3)).unwrap());
    }

    #[test]
    fn polite_needs_consent_and_never_forces_owned_child() {
        let mut fixture = Fixture::new();
        let identity = fixture.spawn("ignore");
        let watch = ProcessWatch::open_matching(identity).unwrap();
        let lease = ApplicationLease::acquire(&fixture.folder).unwrap();
        let mut effects = ProcessEffects::new(&lease);
        // No answer at all, and "nothing in the way" refused because an app is listed: hands off.
        for refused in [None, Some(PreLockChoice::NothingInTheWay)] {
            let mut consent = ProcessConsent::default();
            consent.set_policy(ClosePolicy::Polite);
            if let Some(choice) = refused {
                consent.record(
                    choice,
                    &[ProcessId {
                        pid: identity.pid(),
                        started_ticks: identity.legacy_ticks().unwrap() as u64,
                    }],
                );
            }
            effects
                .begin_lock(EffectPolicy::default(), consent)
                .unwrap();
            let permit = effects.prepare(identity).unwrap();
            assert_eq!(effects.apply(permit), Ok(EffectOutcome::KeptByConsent));
        }
        // No app was in the way: the lock's own record covers an app that starts later.
        let mut consent = ProcessConsent::default();
        consent.set_policy(ClosePolicy::Polite);
        consent.record(PreLockChoice::NothingInTheWay, &[]);
        effects
            .begin_lock(EffectPolicy::default(), consent)
            .unwrap();
        let permit = effects.prepare(identity).unwrap();
        assert!(matches!(
            effects.apply(permit),
            Ok(EffectOutcome::Asked { posted: 1, .. })
        ));
        std::thread::sleep(GRACE + Duration::from_millis(100));
        let permit = effects.prepare(identity).unwrap();
        assert_eq!(effects.apply(permit), Ok(EffectOutcome::KeptByConsent));
        assert!(!watch.has_exited().unwrap());
    }

    #[test]
    fn denied_owned_test_binary_is_terminated_without_polite_grace() {
        let mut fixture = Fixture::new();
        let identity = fixture.spawn("deny");
        let watch = ProcessWatch::open_matching(identity).unwrap();
        let lease = ApplicationLease::acquire(&fixture.folder).unwrap();
        let mut effects = ProcessEffects::new(&lease);
        let mut consent = ProcessConsent::default();
        consent.set_policy(ClosePolicy::Polite);
        consent.record(
            PreLockChoice::CloseListed,
            &[ProcessId {
                pid: identity.pid(),
                started_ticks: identity.legacy_ticks().unwrap() as u64,
            }],
        );
        effects
            .begin_lock(EffectPolicy::default(), consent)
            .unwrap();
        let permit = effects.prepare(identity).unwrap();
        assert!(matches!(
            effects.apply(permit),
            Ok(EffectOutcome::Asked { posted: 1, .. })
        ));
        assert!(!watch.has_exited().unwrap());
        effects
            .begin_lock(EffectPolicy::default(), ProcessConsent::default())
            .unwrap();
        let permit = effects.prepare(identity).unwrap();
        assert_eq!(
            effects.apply(permit),
            Ok(EffectOutcome::TerminationRequested)
        );
        assert!(watch.wait_for_exit(Duration::from_secs(3)).unwrap());
    }

    #[test]
    fn token_sid_must_fit_returned_native_buffer_before_comparison() {
        let mut buffer = [0usize; 128];
        let offset = std::mem::size_of::<TOKEN_USER>();
        let pointer = unsafe { buffer.as_mut_ptr().cast::<u8>().add(offset) };
        unsafe {
            pointer.write(1);
            pointer.add(1).write(1);
        }
        assert!(bounded_sid(&buffer, offset + 12, pointer.cast()).is_ok());
        assert!(bounded_sid(&buffer, offset + 11, pointer.cast()).is_err());
        assert!(bounded_sid(&buffer, offset + 16, unsafe { pointer.add(1) }.cast()).is_err());
        assert!(bounded_sid(&buffer, offset + 12, std::ptr::null_mut()).is_err());
        assert!(bounded_sid(&buffer, offset + 12, buffer.as_ptr().cast_mut().cast()).is_err());
        assert!(bounded_sid(&buffer, std::mem::size_of_val(&buffer) + 1, pointer.cast()).is_err());
        unsafe {
            pointer.add(1).write(16);
        }
        assert!(bounded_sid(&buffer, std::mem::size_of_val(&buffer), pointer.cast()).is_err());
        unsafe {
            pointer.add(1).write(1);
            pointer.write(2);
        }
        assert!(bounded_sid(&buffer, offset + 12, pointer.cast()).is_err());
    }

    #[test]
    fn native_close_adapter_holds_process_identity_and_refuses_stale_or_self_targets() {
        let mut fixture = Fixture::new();
        let identity = fixture.spawn("close");
        let watch = ProcessWatch::open_matching(identity).unwrap();
        assert_eq!(
            request_close(ProcessWatch::current().unwrap().identity(), true),
            Err(EffectError::Excluded)
        );
        let stale = ProcessIdentity::from_legacy_ticks(
            identity.pid(),
            identity.legacy_ticks().unwrap() + 1,
        )
        .unwrap();
        assert_eq!(request_close(stale, true), Err(EffectError::Changed));
        assert!(!watch.has_exited().unwrap());
        assert_eq!(request_close(identity, true), Ok(1));
        assert!(watch.wait_for_exit(Duration::from_secs(3)).unwrap());
    }
}
