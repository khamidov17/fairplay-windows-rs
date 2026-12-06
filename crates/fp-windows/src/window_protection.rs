use crate::runtime::{ProcessIdentity, ProcessWatch};
use fp_core::foreground::{self, Decision, ForegroundPolicy, Observation};
use rand_core::{OsRng, RngCore};
use std::{marker::PhantomData, rc::Rc};
use windows_sys::Win32::{
    Foundation::{GetLastError, HWND, SetLastError},
    System::Threading::{AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId},
    UI::WindowsAndMessaging::{
        BringWindowToTop, GA_ROOT, GWL_EXSTYLE, GetAncestor, GetForegroundWindow, GetPropW,
        GetWindowDisplayAffinity, GetWindowLongPtrW, GetWindowThreadProcessId, HWND_NOTOPMOST,
        HWND_TOPMOST, IsWindow, RemovePropW, SW_RESTORE, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_SHOWWINDOW, SetForegroundWindow, SetPropW,
        SetWindowDisplayAffinity, SetWindowPos, ShowWindow, SwitchToThisWindow,
        WDA_EXCLUDEFROMCAPTURE, WS_EX_TOPMOST,
    },
};
use windows_sys::core::w;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowError {
    Invalid,
    AlreadyBound,
    Stale,
    Unavailable,
    UnsupportedCapture,
    RestorationFailed,
    UntrustedVpn,
}

pub struct WindowProtection {
    hwnd: HWND,
    thread: u32,
    token: usize,
    original_topmost: bool,
    original_affinity: Option<u32>,
    topmost_dirty: bool,
    capture_dirty: bool,
    thread_bound: PhantomData<Rc<()>>,
}

impl WindowProtection {
    pub fn bind(window: usize) -> Result<Self, WindowError> {
        let hwnd = window as HWND;
        let thread = unsafe { GetCurrentThreadId() };
        owned_window(hwnd, thread)?;
        if !unsafe { GetPropW(hwnd, w!("FairPlay.WindowProtection.v1")) }.is_null() {
            return Err(WindowError::AlreadyBound);
        }
        let original_topmost = topmost(hwnd)?;
        let original_affinity = affinity(hwnd).ok();
        let mut random = [0u8; std::mem::size_of::<usize>()];
        OsRng
            .try_fill_bytes(&mut random)
            .map_err(|_| WindowError::Unavailable)?;
        let token = usize::from_le_bytes(random);
        if token == 0
            || unsafe { SetPropW(hwnd, w!("FairPlay.WindowProtection.v1"), token as _) } == 0
        {
            return Err(WindowError::Unavailable);
        }
        Ok(Self {
            hwnd,
            thread,
            token,
            original_topmost,
            original_affinity,
            topmost_dirty: false,
            capture_dirty: false,
            thread_bound: PhantomData,
        })
    }

    fn valid(&self) -> Result<(), WindowError> {
        owned_window(self.hwnd, self.thread).map_err(|_| WindowError::Stale)?;
        if unsafe { GetPropW(self.hwnd, w!("FairPlay.WindowProtection.v1")) } as usize != self.token
        {
            return Err(WindowError::Stale);
        }
        Ok(())
    }

    pub fn set_topmost(&mut self) -> Result<(), WindowError> {
        self.valid()?;
        self.topmost_dirty = true;
        if self.set_topmost_exact(true).is_err() {
            return if self.restore_topmost().is_ok() {
                Err(WindowError::Unavailable)
            } else {
                Err(WindowError::RestorationFailed)
            };
        }
        Ok(())
    }

    fn set_topmost_exact(&self, enabled: bool) -> Result<(), WindowError> {
        self.valid()?;
        let ok = unsafe {
            SetWindowPos(
                self.hwnd,
                if enabled {
                    HWND_TOPMOST
                } else {
                    HWND_NOTOPMOST
                },
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            )
        };
        self.valid()?;
        if ok == 0 || topmost(self.hwnd)? != enabled {
            Err(WindowError::Unavailable)
        } else {
            Ok(())
        }
    }

    pub fn exclude_from_capture(&mut self) -> Result<(), WindowError> {
        self.valid()?;
        if self.original_affinity.is_none() {
            return Err(WindowError::UnsupportedCapture);
        }
        self.capture_dirty = true;
        let ok = unsafe { SetWindowDisplayAffinity(self.hwnd, WDA_EXCLUDEFROMCAPTURE) };
        self.valid()?;
        if ok == 0 || affinity(self.hwnd) != Ok(WDA_EXCLUDEFROMCAPTURE) {
            return if self.restore_capture().is_ok() {
                Err(WindowError::UnsupportedCapture)
            } else {
                Err(WindowError::RestorationFailed)
            };
        }
        Ok(())
    }

    fn restore_topmost(&mut self) -> Result<(), WindowError> {
        if self.topmost_dirty {
            self.set_topmost_exact(self.original_topmost)?;
            self.topmost_dirty = false;
        }
        Ok(())
    }

    fn restore_capture(&mut self) -> Result<(), WindowError> {
        if self.capture_dirty {
            self.valid()?;
            let original = self
                .original_affinity
                .ok_or(WindowError::UnsupportedCapture)?;
            if affinity(self.hwnd) == Ok(original) {
                self.capture_dirty = false;
                return Ok(());
            }
            let ok = unsafe { SetWindowDisplayAffinity(self.hwnd, original) };
            self.valid()?;
            if ok == 0 || affinity(self.hwnd) != Ok(original) {
                return Err(WindowError::RestorationFailed);
            }
            self.capture_dirty = false;
        }
        Ok(())
    }

    pub fn restore(&mut self) -> Result<(), WindowError> {
        self.valid()?;
        let capture = self.restore_capture();
        let topmost = self.restore_topmost();
        capture.and(topmost)
    }
}

impl Drop for WindowProtection {
    fn drop(&mut self) {
        let _ = self.restore();
        if self.valid().is_ok() {
            unsafe {
                RemovePropW(self.hwnd, w!("FairPlay.WindowProtection.v1"));
            }
        }
    }
}

fn owned_window(hwnd: HWND, thread: u32) -> Result<(), WindowError> {
    let mut pid = 0;
    if thread != unsafe { GetCurrentThreadId() }
        || hwnd.is_null()
        || unsafe { IsWindow(hwnd) } == 0
        || unsafe { GetAncestor(hwnd, GA_ROOT) } != hwnd
        || unsafe { GetWindowThreadProcessId(hwnd, &mut pid) } != thread
        || pid != unsafe { GetCurrentProcessId() }
    {
        Err(WindowError::Invalid)
    } else {
        Ok(())
    }
}

fn topmost(hwnd: HWND) -> Result<bool, WindowError> {
    unsafe {
        SetLastError(0);
    }
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
    if style == 0 && unsafe { GetLastError() } != 0 {
        Err(WindowError::Unavailable)
    } else {
        Ok(style as u32 & WS_EX_TOPMOST != 0)
    }
}

fn affinity(hwnd: HWND) -> Result<u32, WindowError> {
    let mut value = 0;
    if unsafe { GetWindowDisplayAffinity(hwnd, &mut value) } == 0 {
        Err(WindowError::UnsupportedCapture)
    } else {
        Ok(value)
    }
}

pub trait VpnTrustEvidence: Send + Sync {}

pub trait VpnTrustVerifier {
    fn verify(
        &mut self,
        process: &ProcessWatch,
    ) -> Result<Option<Box<dyn VpnTrustEvidence>>, WindowError>;
}

pub struct TrustedVpnForeground {
    process: ProcessWatch,
    _evidence: Box<dyn VpnTrustEvidence>,
}

impl TrustedVpnForeground {
    pub fn verify(
        identity: ProcessIdentity,
        verifier: &mut impl VpnTrustVerifier,
    ) -> Result<Self, WindowError> {
        let process =
            ProcessWatch::open_matching(identity).map_err(|_| WindowError::UntrustedVpn)?;
        let evidence = verifier
            .verify(&process)?
            .ok_or(WindowError::UntrustedVpn)?;
        if process.has_exited().map_err(|_| WindowError::Unavailable)? {
            return Err(WindowError::UntrustedVpn);
        }
        Ok(Self {
            process,
            _evidence: evidence,
        })
    }

    pub fn holds(&self, pid: u32) -> bool {
        self.process.identity().pid() == pid && matches!(self.process.has_exited(), Ok(false))
    }
}

struct AttachedInput {
    source: u32,
    target: u32,
    attached: bool,
}

impl AttachedInput {
    fn new(target: u32) -> Self {
        let source = unsafe { GetCurrentThreadId() };
        let attached =
            target != 0 && target != source && unsafe { AttachThreadInput(source, target, 1) } != 0;
        Self {
            source,
            target,
            attached,
        }
    }

    fn detach(&mut self) -> Result<(), WindowError> {
        if self.attached {
            if unsafe { AttachThreadInput(self.source, self.target, 0) } == 0 {
                return Err(WindowError::Unavailable);
            }
            self.attached = false;
        }
        Ok(())
    }
}

impl Drop for AttachedInput {
    fn drop(&mut self) {
        let _ = self.detach();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ForegroundTick {
    pub report_pid: Option<u32>,
    pub reclaimed: bool,
    pub reclaim_failed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReclaimOutcome {
    Reclaimed,
    Exempt,
    NotReclaimed,
}

pub struct ForegroundGuard {
    protection: WindowProtection,
    policy: ForegroundPolicy,
}

impl ForegroundGuard {
    pub fn new(protection: WindowProtection) -> Self {
        Self {
            protection,
            policy: ForegroundPolicy::default(),
        }
    }

    pub fn set_topmost(&mut self) -> Result<(), WindowError> {
        self.protection.set_topmost()
    }

    pub fn exclude_from_capture(&mut self) -> Result<(), WindowError> {
        self.protection.exclude_from_capture()
    }

    pub fn tick(
        &mut self,
        now_ms: u64,
        vpn: Option<&TrustedVpnForeground>,
    ) -> Result<ForegroundTick, WindowError> {
        self.protection.valid()?;
        let original = unsafe { GetForegroundWindow() };
        let observation = self.observation(original, vpn);
        let decision = self.policy.observe(observation, now_ms);
        let Decision::Reclaim { report_pid } = decision else {
            return Ok(ForegroundTick {
                report_pid: None,
                reclaimed: observation == Observation::ExamWindow,
                reclaim_failed: false,
            });
        };
        let outcome = self.force_foreground(vpn, true)?;
        let reclaimed = outcome == ReclaimOutcome::Reclaimed;
        let after = unsafe { GetForegroundWindow() };
        Ok(ForegroundTick {
            report_pid,
            reclaimed,
            reclaim_failed: outcome == ReclaimOutcome::NotReclaimed
                && foreground::reclaim_failed(original as usize, after as usize, reclaimed),
        })
    }

    fn observation(&self, foreground: HWND, vpn: Option<&TrustedVpnForeground>) -> Observation {
        if foreground == self.protection.hwnd {
            Observation::ExamWindow
        } else if foreground.is_null() {
            Observation::NoWindow
        } else {
            let mut pid = 0;
            unsafe {
                GetWindowThreadProcessId(foreground, &mut pid);
            }
            if pid == unsafe { GetCurrentProcessId() } {
                Observation::OwnProcess
            } else if vpn.is_some_and(|vpn| vpn.holds(pid)) {
                Observation::TrustedVpn
            } else {
                Observation::OtherProcess(pid)
            }
        }
    }

    pub fn bring_to_front(&mut self) -> Result<bool, WindowError> {
        self.protection.valid()?;
        unsafe {
            ShowWindow(self.protection.hwnd, SW_RESTORE);
        }
        self.protection.valid()?;
        Ok(self.force_foreground(None, false)? == ReclaimOutcome::Reclaimed)
    }

    fn force_foreground(
        &mut self,
        vpn: Option<&TrustedVpnForeground>,
        respect_exemptions: bool,
    ) -> Result<ReclaimOutcome, WindowError> {
        let result = self.force_foreground_inner(vpn, respect_exemptions);
        if result.is_err() && self.protection.restore().is_err() {
            return Err(WindowError::RestorationFailed);
        }
        result
    }

    fn foreground_outcome(
        &self,
        foreground: HWND,
        vpn: Option<&TrustedVpnForeground>,
        respect_exemptions: bool,
    ) -> Option<ReclaimOutcome> {
        match self.observation(foreground, vpn) {
            Observation::ExamWindow => Some(ReclaimOutcome::Reclaimed),
            Observation::OwnProcess | Observation::TrustedVpn if respect_exemptions => {
                Some(ReclaimOutcome::Exempt)
            }
            _ => None,
        }
    }

    fn force_foreground_inner(
        &mut self,
        vpn: Option<&TrustedVpnForeground>,
        respect_exemptions: bool,
    ) -> Result<ReclaimOutcome, WindowError> {
        for _ in 0..2 {
            self.protection.valid()?;
            let foreground = unsafe { GetForegroundWindow() };
            if let Some(outcome) = self.foreground_outcome(foreground, vpn, respect_exemptions) {
                return Ok(outcome);
            }
            let target = if foreground.is_null() {
                0
            } else {
                unsafe { GetWindowThreadProcessId(foreground, std::ptr::null_mut()) }
            };
            let mut attached = AttachedInput::new(target);
            if let Some(outcome) =
                self.foreground_outcome(unsafe { GetForegroundWindow() }, vpn, respect_exemptions)
            {
                attached.detach()?;
                return Ok(outcome);
            }
            unsafe {
                BringWindowToTop(self.protection.hwnd);
            }
            self.protection.valid()?;
            if self.foreground_outcome(unsafe { GetForegroundWindow() }, vpn, respect_exemptions)
                == Some(ReclaimOutcome::Exempt)
            {
                attached.detach()?;
                return Ok(ReclaimOutcome::Exempt);
            }
            unsafe {
                SetForegroundWindow(self.protection.hwnd);
            }
            self.protection.valid()?;
            if self.foreground_outcome(unsafe { GetForegroundWindow() }, vpn, respect_exemptions)
                == Some(ReclaimOutcome::Exempt)
            {
                attached.detach()?;
                return Ok(ReclaimOutcome::Exempt);
            }
            self.protection.topmost_dirty = true;
            let positioned = unsafe {
                SetWindowPos(
                    self.protection.hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                )
            };
            attached.detach()?;
            self.protection.valid()?;
            if positioned == 0 {
                return Err(WindowError::Unavailable);
            }
            if let Some(outcome) =
                self.foreground_outcome(unsafe { GetForegroundWindow() }, vpn, respect_exemptions)
            {
                return Ok(outcome);
            }
            unsafe {
                SwitchToThisWindow(self.protection.hwnd, 1);
            }
        }
        self.protection.valid()?;
        Ok(self
            .foreground_outcome(unsafe { GetForegroundWindow() }, vpn, respect_exemptions)
            .unwrap_or(ReclaimOutcome::NotReclaimed))
    }

    pub fn restore(&mut self) -> Result<(), WindowError> {
        self.protection.restore()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;
    use windows_sys::Win32::System::StationsAndDesktops::{
        CloseDesktop, CreateDesktopW, GetThreadDesktop, SetThreadDesktop,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_CHILD};

    struct Window(HWND);
    impl Window {
        fn new(parent: HWND) -> Self {
            let hwnd = unsafe {
                CreateWindowExW(
                    0,
                    w!("STATIC"),
                    w!("FairPlay private window test"),
                    if parent.is_null() { 0 } else { WS_CHILD },
                    0,
                    0,
                    10,
                    10,
                    parent,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
            assert!(!hwnd.is_null());
            Self(hwnd)
        }
    }
    impl Drop for Window {
        fn drop(&mut self) {
            unsafe {
                DestroyWindow(self.0);
            }
        }
    }

    fn isolated(work: impl FnOnce() + Send + 'static) {
        let name: Vec<_> = format!(
            "FairPlayProtection-{}-{}",
            std::process::id(),
            OsRng.next_u64()
        )
        .encode_utf16()
        .chain(Some(0))
        .collect();
        let desktop = unsafe {
            CreateDesktopW(
                name.as_ptr(),
                null_mut(),
                null_mut(),
                0,
                0x000f_01ff,
                null_mut(),
            )
        };
        assert!(!desktop.is_null());
        let bits = desktop as usize;
        let result = std::thread::spawn(move || {
            assert_ne!(unsafe { SetThreadDesktop(bits as _) }, 0);
            work();
        })
        .join();
        assert_ne!(unsafe { CloseDesktop(desktop) }, 0);
        result.unwrap();
    }

    #[test]
    fn owned_window_topmost_round_trips_original_state_and_capture_reports_actual_support() {
        isolated(|| {
            let window = Window::new(null_mut());
            assert!(!topmost(window.0).unwrap());
            let original_affinity = affinity(window.0).ok();
            {
                let mut protection = WindowProtection::bind(window.0 as usize).unwrap();
                assert!(matches!(
                    WindowProtection::bind(window.0 as usize),
                    Err(WindowError::AlreadyBound)
                ));
                protection.set_topmost().unwrap();
                assert!(topmost(window.0).unwrap());
                match protection.exclude_from_capture() {
                    Ok(()) => assert_eq!(affinity(window.0), Ok(WDA_EXCLUDEFROMCAPTURE)),
                    Err(WindowError::UnsupportedCapture) => {
                        assert_eq!(affinity(window.0).ok(), original_affinity)
                    }
                    other => panic!("unexpected capture outcome: {other:?}"),
                }
                protection.restore().unwrap();
                assert!(!topmost(window.0).unwrap());
                assert_eq!(affinity(window.0).ok(), original_affinity);
            }
            assert!(unsafe { GetPropW(window.0, w!("FairPlay.WindowProtection.v1")) }.is_null());
            assert_ne!(
                unsafe {
                    SetWindowPos(
                        window.0,
                        HWND_TOPMOST,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    )
                },
                0
            );
            {
                let mut protection = WindowProtection::bind(window.0 as usize).unwrap();
                protection.set_topmost().unwrap();
            }
            assert!(topmost(window.0).unwrap());
        });
    }

    #[test]
    fn foreign_thread_child_destroyed_and_replaced_property_bindings_never_receive_effects() {
        isolated(|| {
            assert!(matches!(
                WindowProtection::bind(0),
                Err(WindowError::Invalid)
            ));
            let window = Window::new(null_mut());
            let child = Window::new(window.0);
            assert!(matches!(
                WindowProtection::bind(child.0 as usize),
                Err(WindowError::Invalid)
            ));
            let bits = window.0 as usize;
            std::thread::spawn(move || {
                assert!(matches!(
                    WindowProtection::bind(bits),
                    Err(WindowError::Invalid)
                ))
            })
            .join()
            .unwrap();
            let mut protection = WindowProtection::bind(window.0 as usize).unwrap();
            let replacement = protection.token.wrapping_add(1).max(1);
            assert_ne!(replacement, protection.token);
            assert_ne!(
                unsafe {
                    SetPropW(
                        window.0,
                        w!("FairPlay.WindowProtection.v1"),
                        replacement as _,
                    )
                },
                0
            );
            assert_eq!(protection.set_topmost(), Err(WindowError::Stale));
            assert!(!topmost(window.0).unwrap());
            drop(protection);
            assert_eq!(
                unsafe { GetPropW(window.0, w!("FairPlay.WindowProtection.v1")) } as usize,
                replacement
            );
            unsafe {
                RemovePropW(window.0, w!("FairPlay.WindowProtection.v1"));
            }
            let mut protection = WindowProtection::bind(window.0 as usize).unwrap();
            drop(child);
            drop(window);
            assert_eq!(protection.restore(), Err(WindowError::Stale));
            assert_eq!(protection.exclude_from_capture(), Err(WindowError::Stale));
        });
    }

    #[test]
    fn own_modal_classification_is_read_only_and_input_attachment_detaches_on_scope_exit() {
        isolated(|| {
            let exam = Window::new(null_mut());
            let modal = Window::new(null_mut());
            let guard = ForegroundGuard::new(WindowProtection::bind(exam.0 as usize).unwrap());
            assert_eq!(guard.observation(exam.0, None), Observation::ExamWindow);
            assert_eq!(guard.observation(modal.0, None), Observation::OwnProcess);
            assert_eq!(
                guard.foreground_outcome(modal.0, None, true),
                Some(ReclaimOutcome::Exempt)
            );
            assert_eq!(guard.foreground_outcome(modal.0, None, false), None);
            assert_eq!(
                guard.foreground_outcome(exam.0, None, true),
                Some(ReclaimOutcome::Reclaimed)
            );
            assert_eq!(guard.observation(null_mut(), None), Observation::NoWindow);
            let mut same = AttachedInput::new(unsafe { GetCurrentThreadId() });
            assert!(!same.attached);
            same.detach().unwrap();
            let mut no_target = AttachedInput::new(0);
            assert!(!no_target.attached);
            no_target.detach().unwrap();
            let desktop = unsafe { GetThreadDesktop(GetCurrentThreadId()) } as usize;
            let (ready_tx, ready_rx) = std::sync::mpsc::channel();
            let (done_tx, done_rx) = std::sync::mpsc::channel();
            let worker = std::thread::spawn(move || {
                assert_ne!(unsafe { SetThreadDesktop(desktop as _) }, 0);
                let _window = Window::new(null_mut());
                ready_tx.send(unsafe { GetCurrentThreadId() }).unwrap();
                done_rx
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap();
            });
            let target = ready_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
            let mut attached = AttachedInput::new(target);
            assert!(attached.attached);
            attached.detach().unwrap();
            assert!(!attached.attached);
            {
                let attached = AttachedInput::new(target);
                assert!(attached.attached);
            }
            done_tx.send(()).unwrap();
            worker.join().unwrap();
        });
    }

    #[test]
    fn vpn_exception_requires_explicit_verification_of_creation_bound_process() {
        struct Verifier {
            allow: bool,
            calls: usize,
        }
        struct Evidence;
        impl VpnTrustEvidence for Evidence {}
        impl VpnTrustVerifier for Verifier {
            fn verify(
                &mut self,
                _: &ProcessWatch,
            ) -> Result<Option<Box<dyn VpnTrustEvidence>>, WindowError> {
                self.calls += 1;
                Ok(self
                    .allow
                    .then(|| Box::new(Evidence) as Box<dyn VpnTrustEvidence>))
            }
        }
        let process = ProcessWatch::open(std::process::id()).unwrap();
        let mut verifier = Verifier {
            allow: false,
            calls: 0,
        };
        assert!(matches!(
            TrustedVpnForeground::verify(process.identity(), &mut verifier),
            Err(WindowError::UntrustedVpn)
        ));
        verifier.allow = true;
        let permitted = TrustedVpnForeground::verify(process.identity(), &mut verifier).unwrap();
        assert!(permitted.holds(std::process::id()));
        assert!(!permitted.holds(0));
        let wrong = ProcessIdentity::from_legacy_ticks(
            std::process::id(),
            process.identity().legacy_ticks().unwrap() + 1,
        )
        .unwrap();
        assert!(matches!(
            TrustedVpnForeground::verify(wrong, &mut verifier),
            Err(WindowError::UntrustedVpn)
        ));
        assert_eq!(verifier.calls, 2);
    }
}
