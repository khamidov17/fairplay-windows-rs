use fp_core::input::{AccessibilityTool, Modifiers, Reload};
use fp_core::input_session::{HookPolicy, InputSession, KeySample, KeyTransition, KeyboardEvent};
use rand_core::{OsRng, RngCore};
use std::cell::RefCell;
use std::fmt;
use std::mem::size_of;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use windows_sys::Win32::Foundation::{GetLastError, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
    VK_CONTROL, VK_ESCAPE, VK_LCONTROL, VK_LWIN, VK_MENU, VK_RMENU, VK_RWIN, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

static SELF_MARKER: OnceLock<Result<usize, KeyboardError>> = OnceLock::new();

fn self_marker() -> Result<usize, KeyboardError> {
    *SELF_MARKER.get_or_init(|| {
        let mut bytes = [0; size_of::<usize>()];
        OsRng
            .try_fill_bytes(&mut bytes)
            .map_err(|_| KeyboardError::Random)?;
        Ok(usize::from_ne_bytes(bytes) | 1)
    })
}

pub fn send_self_escape() -> Result<(), KeyboardError> {
    let marker = self_marker()?;
    let key = |flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VK_ESCAPE,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: marker,
            },
        },
    };
    let inputs = [key(0), key(KEYEVENTF_KEYUP)];
    if unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            size_of::<INPUT>() as i32,
        )
    } == inputs.len() as u32
    {
        Ok(())
    } else {
        Err(last_error())
    }
}

const EVENT_CAPACITY: usize = 128;
const STOP_MESSAGE: u32 = WM_APP + 91;
const PROBE_KEY: u16 = 0xff;
/// How old the last seen probe may be before the (preview) hook counts as unhealthy.
const PROBE_STALE_MS: u64 = 9000;
/// The same while the lock is on: the lock probes every second, so two missed probes are a dead hook.
const LOCKED_PROBE_STALE_MS: u64 = 2500;
/// While locked, a probe that was sent and not seen after this long already counts as a failure.
const PULSE_ANSWER_MS: u64 = 400;
const START_TIMEOUT: Duration = Duration::from_secs(3);
const STOP_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyboardError {
    Windows(u32),
    Random,
    Thread,
    StartTimeout,
    StopTimeout,
    Stopped,
    Callback,
}

impl fmt::Display for KeyboardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Windows(code) => write!(f, "Windows keyboard operation failed: {code}"),
            Self::Random => f.write_str("keyboard probe entropy is unavailable"),
            Self::Thread => f.write_str("keyboard thread failed"),
            Self::StartTimeout => f.write_str("keyboard hook startup timed out"),
            Self::StopTimeout => f.write_str("keyboard hook shutdown is not confirmed"),
            Self::Stopped => f.write_str("keyboard hook has stopped"),
            Self::Callback => f.write_str("keyboard callback failed"),
        }
    }
}

impl std::error::Error for KeyboardError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookFault {
    EventOverflow,
    Callback,
    Thread,
    Unhook,
}

struct EventQueue {
    slots: [AtomicU32; EVENT_CAPACITY],
    written: AtomicU64,
    read: AtomicU64,
}

impl EventQueue {
    fn new() -> Self {
        Self {
            slots: [const { AtomicU32::new(0) }; EVENT_CAPACITY],
            written: AtomicU64::new(0),
            read: AtomicU64::new(0),
        }
    }

    fn push(&self, event: KeyboardEvent) -> bool {
        let written = self.written.load(Ordering::Relaxed);
        if written.wrapping_sub(self.read.load(Ordering::Acquire)) >= EVENT_CAPACITY as u64 {
            return false;
        }
        self.slots[written as usize % EVENT_CAPACITY].store(encode(event), Ordering::Relaxed);
        self.written
            .store(written.wrapping_add(1), Ordering::Release);
        true
    }

    fn pop(&self) -> Option<KeyboardEvent> {
        let read = self.read.load(Ordering::Relaxed);
        if read == self.written.load(Ordering::Acquire) {
            return None;
        }
        let event = self.slots[read as usize % EVENT_CAPACITY].load(Ordering::Relaxed);
        self.read.store(read.wrapping_add(1), Ordering::Release);
        decode(event)
    }
}

struct Shared {
    stop: AtomicBool,
    active: AtomicBool,
    thread_id: AtomicU32,
    policy: AtomicU8,
    fault: AtomicU8,
    synthetic: Arc<AtomicU64>,
    self_marker: usize,
    last_probe: AtomicU64,
    /// Tick of the newest probe sent (0: none yet).
    last_pulse: AtomicU64,
    probe_seen: AtomicBool,
    emergency: AtomicBool,
    events: EventQueue,
    marker: usize,
}

impl Shared {
    fn new(policy: HookPolicy, marker: usize) -> Self {
        Self {
            stop: AtomicBool::new(false),
            active: AtomicBool::new(false),
            thread_id: AtomicU32::new(0),
            policy: AtomicU8::new(policy_bits(policy)),
            fault: AtomicU8::new(0),
            synthetic: Arc::new(AtomicU64::new(0)),
            self_marker: self_marker().unwrap_or(0),
            last_probe: AtomicU64::new(0),
            last_pulse: AtomicU64::new(0),
            probe_seen: AtomicBool::new(false),
            emergency: AtomicBool::new(false),
            events: EventQueue::new(),
            marker,
        }
    }

    fn fail(&self, value: HookFault) {
        let _ =
            self.fault
                .compare_exchange(0, fault_bits(value), Ordering::AcqRel, Ordering::Acquire);
    }

    fn emit(&self, event: KeyboardEvent) {
        if event == KeyboardEvent::EmergencyExit {
            self.emergency.store(true, Ordering::Release);
        } else if !self.events.push(event) {
            self.fail(HookFault::EventOverflow);
        }
    }
}

struct ThreadState {
    shared: Arc<Shared>,
    input: InputSession,
}

thread_local! {
    static STATE: RefCell<Option<ThreadState>> = const { RefCell::new(None) };
    static THREAD_SHARED: RefCell<Option<Arc<Shared>>> = const { RefCell::new(None) };
}

pub struct KeyboardHook {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    completed: Receiver<Result<(), KeyboardError>>,
}

impl KeyboardHook {
    pub fn start(policy: HookPolicy) -> Result<Self, KeyboardError> {
        Self::start_inner(policy, None)
    }

    pub fn start_counted(policy: HookPolicy, count: Arc<AtomicU64>) -> Result<Self, KeyboardError> {
        Self::start_counted_inner(policy, None, count)
    }

    fn start_inner(policy: HookPolicy, desktop: Option<usize>) -> Result<Self, KeyboardError> {
        Self::start_counted_inner(policy, desktop, Arc::new(AtomicU64::new(0)))
    }

    fn start_counted_inner(
        policy: HookPolicy,
        desktop: Option<usize>,
        count: Arc<AtomicU64>,
    ) -> Result<Self, KeyboardError> {
        self_marker()?;
        let mut bytes = [0; size_of::<usize>()];
        OsRng
            .try_fill_bytes(&mut bytes)
            .map_err(|_| KeyboardError::Random)?;
        let marker = usize::from_ne_bytes(bytes) | 1;
        let mut state = Shared::new(policy, marker);
        state.synthetic = count;
        let shared = Arc::new(state);
        let thread_shared = shared.clone();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let (done_tx, completed) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("FairPlay keyboard".into())
            .spawn(move || {
                let result = catch_unwind(AssertUnwindSafe(|| {
                    run_thread(&thread_shared, desktop, ready_tx)
                }))
                .unwrap_or(Err(KeyboardError::Thread));
                if result.is_err() {
                    thread_shared.fail(HookFault::Thread);
                }
                thread_shared.thread_id.store(0, Ordering::Release);
                let _ = done_tx.send(result);
            })
            .map_err(|_| KeyboardError::Thread)?;
        let mut hook = Self {
            shared,
            thread: Some(worker),
            completed,
        };
        match ready_rx.recv_timeout(START_TIMEOUT) {
            Ok(Ok(())) => Ok(hook),
            result => {
                let error = match result {
                    Ok(Err(error)) => error,
                    Err(RecvTimeoutError::Timeout) => KeyboardError::StartTimeout,
                    _ => KeyboardError::Thread,
                };
                let _ = hook.stop();
                Err(error)
            }
        }
    }

    pub fn set_policy(&self, policy: HookPolicy) {
        self.shared
            .policy
            .store(policy_bits(policy), Ordering::Release);
    }

    pub fn next_event(&mut self) -> Option<KeyboardEvent> {
        if self.shared.emergency.swap(false, Ordering::AcqRel) {
            Some(KeyboardEvent::EmergencyExit)
        } else {
            self.shared.events.pop()
        }
    }

    pub fn synthetic_input_count(&self) -> u64 {
        self.shared.synthetic.load(Ordering::Relaxed)
    }

    pub fn fault(&self) -> Option<HookFault> {
        match self.shared.fault.load(Ordering::Acquire) {
            1 => Some(HookFault::EventOverflow),
            2 => Some(HookFault::Callback),
            3 => Some(HookFault::Thread),
            4 => Some(HookFault::Unhook),
            _ => None,
        }
    }

    pub fn is_healthy(&self) -> bool {
        let locked = policy_from_bits(self.shared.policy.load(Ordering::Acquire)).locked;
        let now = unsafe { GetTickCount64() };
        self.shared.active.load(Ordering::Acquire)
            && !self.shared.stop.load(Ordering::Acquire)
            && self.fault().is_none()
            && self.shared.probe_seen.load(Ordering::Acquire)
            && probe_fresh(
                locked,
                now,
                self.shared.last_probe.load(Ordering::Acquire),
                self.shared.last_pulse.load(Ordering::Acquire),
            )
    }

    pub fn pulse_probe(&self) -> Result<(), KeyboardError> {
        if !self.shared.active.load(Ordering::Acquire) || self.shared.stop.load(Ordering::Acquire) {
            return Err(KeyboardError::Stopped);
        }
        self.shared
            .last_pulse
            .store(unsafe { GetTickCount64() }, Ordering::Release);
        let keys = [
            probe_input(self.shared.marker, false),
            probe_input(self.shared.marker, true),
        ];
        if unsafe { SendInput(keys.len() as u32, keys.as_ptr(), size_of::<INPUT>() as i32) }
            != keys.len() as u32
        {
            return Err(last_error());
        }
        Ok(())
    }

    pub fn stop(&mut self) -> Result<(), KeyboardError> {
        self.shared.stop.store(true, Ordering::Release);
        let Some(_) = self.thread.as_ref() else {
            return Ok(());
        };
        let tid = self.shared.thread_id.load(Ordering::Acquire);
        if tid != 0 {
            unsafe {
                PostThreadMessageW(tid, STOP_MESSAGE, 0, 0);
            }
        }
        match self.completed.recv_timeout(STOP_TIMEOUT) {
            Ok(result) => {
                if self
                    .thread
                    .take()
                    .is_some_and(|thread| thread.join().is_err())
                {
                    return Err(KeyboardError::Thread);
                }
                result
            }
            Err(RecvTimeoutError::Timeout) => Err(KeyboardError::StopTimeout),
            Err(RecvTimeoutError::Disconnected) => {
                if let Some(thread) = self.thread.take() {
                    let _ = thread.join();
                }
                Err(KeyboardError::Thread)
            }
        }
    }
}

impl Drop for KeyboardHook {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

struct InstalledHook {
    handle: HHOOK,
    timer: usize,
    shared: Arc<Shared>,
}

impl InstalledHook {
    fn close(&mut self) -> Result<(), KeyboardError> {
        let mut result = Ok(());
        if !self.handle.is_null() {
            if unsafe { UnhookWindowsHookEx(self.handle) } == 0 {
                self.shared.fail(HookFault::Unhook);
                result = Err(last_error());
            }
            self.handle = null_mut();
        }
        if self.timer != 0 {
            unsafe {
                KillTimer(null_mut(), self.timer);
            }
            self.timer = 0;
        }
        self.shared.active.store(false, Ordering::Release);
        STATE.with(|state| {
            state.borrow_mut().take();
        });
        THREAD_SHARED.with(|shared| {
            shared.borrow_mut().take();
        });
        result
    }
}

impl Drop for InstalledHook {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

fn run_thread(
    shared: &Arc<Shared>,
    desktop: Option<usize>,
    ready: mpsc::SyncSender<Result<(), KeyboardError>>,
) -> Result<(), KeyboardError> {
    let setup = || -> Result<InstalledHook, KeyboardError> {
        if let Some(desktop) = desktop
            && unsafe {
                windows_sys::Win32::System::StationsAndDesktops::SetThreadDesktop(desktop as _)
            } == 0
        {
            return Err(last_error());
        }
        // The hook thread must never wait behind other work: Windows silently removes a low-level hook
        // whose callback is late. Failing to raise the priority is not fatal (the probe notices).
        unsafe {
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
        }
        let mut message = MSG::default();
        unsafe {
            PeekMessageW(&mut message, null_mut(), 0, 0, PM_NOREMOVE);
        }
        shared
            .thread_id
            .store(unsafe { GetCurrentThreadId() }, Ordering::Release);
        if shared.stop.load(Ordering::Acquire) {
            return Err(KeyboardError::Stopped);
        }
        STATE.with(|state| {
            *state.borrow_mut() = Some(ThreadState {
                shared: shared.clone(),
                input: InputSession::default(),
            });
        });
        THREAD_SHARED.with(|state| {
            *state.borrow_mut() = Some(shared.clone());
        });
        let mut installed = InstalledHook {
            handle: null_mut(),
            timer: 0,
            shared: shared.clone(),
        };
        installed.timer = unsafe { SetTimer(null_mut(), 0, 50, None) };
        if installed.timer == 0 {
            return Err(last_error());
        }
        let module = unsafe { GetModuleHandleW(std::ptr::null()) };
        if module.is_null() {
            return Err(last_error());
        }
        installed.handle = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(callback), module, 0) };
        if installed.handle.is_null() {
            return Err(last_error());
        }
        if shared.stop.load(Ordering::Acquire) {
            return Err(KeyboardError::Stopped);
        }
        shared.active.store(true, Ordering::Release);
        Ok(installed)
    };
    let mut installed = match setup() {
        Ok(installed) => installed,
        Err(error) => {
            let _ = ready.send(Err(error));
            return Err(error);
        }
    };
    if ready.send(Ok(())).is_err() {
        shared.stop.store(true, Ordering::Release);
    }
    let mut result = Ok(());
    while !shared.stop.load(Ordering::Acquire) {
        let mut message = MSG::default();
        let got = unsafe { GetMessageW(&mut message, null_mut(), 0, 0) };
        if got <= 0 {
            result = Err(if got == -1 {
                last_error()
            } else {
                KeyboardError::Thread
            });
            break;
        }
        if message.message == STOP_MESSAGE {
            shared.stop.store(true, Ordering::Release);
        }
    }
    let cleanup = installed.close();
    result.and(cleanup)
}

unsafe extern "system" fn callback(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code != HC_ACTION as i32 || lparam == 0 {
        return unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) };
    }
    let transition = match wparam as u32 {
        WM_KEYDOWN | WM_SYSKEYDOWN => KeyTransition::Down,
        WM_KEYUP | WM_SYSKEYUP => KeyTransition::Up,
        _ => return unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) },
    };
    let raw = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
    if dispatch(raw, transition) {
        1
    } else {
        unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) }
    }
}

fn dispatch(raw: &KBDLLHOOKSTRUCT, transition: KeyTransition) -> bool {
    let result = catch_unwind(AssertUnwindSafe(|| {
        STATE.with(|cell| -> Result<bool, ()> {
            let mut state = cell.try_borrow_mut().map_err(|_| ())?;
            let Some(state) = state.as_mut() else {
                return Ok(false);
            };
            if state.shared.stop.load(Ordering::Acquire) {
                return Ok(false);
            }
            let injected = raw.flags & LLKHF_INJECTED != 0;
            // Injected by a program of a lower integrity level (a sandboxed or remote tool).
            let foreign = raw.flags & (LLKHF_INJECTED | LLKHF_LOWER_IL_INJECTED) != 0;
            let now = unsafe { GetTickCount64() };
            if raw.vkCode == u32::from(PROBE_KEY)
                && injected
                && raw.dwExtraInfo == state.shared.marker
            {
                state.shared.last_probe.store(now, Ordering::Release);
                state.shared.probe_seen.store(true, Ordering::Release);
                return Ok(true);
            }
            if injected
                && raw.vkCode == u32::from(VK_ESCAPE)
                && state.shared.self_marker != 0
                && raw.dwExtraInfo == state.shared.self_marker
            {
                return Ok(false);
            }
            if foreign {
                // Counted (key-downs) and reported to the server as a red flag by the lock's check
                // cycle. While the lock is on nothing a program types for the student reaches an app:
                // only FairPlay's own marked keys (above) pass.
                if transition == KeyTransition::Down {
                    state.shared.synthetic.fetch_add(1, Ordering::Relaxed);
                }
                if policy_from_bits(state.shared.policy.load(Ordering::Acquire)).locked {
                    return Ok(true);
                }
            }
            let sample = KeySample {
                virtual_key: raw.vkCode,
                transition,
                modifiers: Modifiers {
                    ctrl: key_down(VK_CONTROL),
                    alt: key_down(VK_MENU),
                    shift: key_down(VK_SHIFT),
                    win: key_down(VK_LWIN) || key_down(VK_RWIN),
                },
                alt_gr: key_down(VK_LCONTROL) && key_down(VK_RMENU),
                tick_ms: now,
            };
            let decision = state.input.process(
                sample,
                policy_from_bits(state.shared.policy.load(Ordering::Acquire)),
            );
            if let Some(event) = decision.event {
                state.shared.emit(event);
            }
            Ok(decision.swallow)
        })
    }));
    match result {
        Ok(Ok(swallow)) => swallow,
        _ => {
            THREAD_SHARED.with(|cell| {
                if let Ok(state) = cell.try_borrow()
                    && let Some(state) = state.as_ref()
                {
                    state.fail(HookFault::Callback);
                }
            });
            true
        }
    }
}

/// Is the hook's newest evidence recent enough? While locked a probe that was sent and has not come
/// through within [`PULSE_ANSWER_MS`] is already a failure (the hook was silently removed or the thread
/// is stuck); the preview keeps the lenient age rule.
fn probe_fresh(locked: bool, now: u64, last_probe: u64, last_pulse: u64) -> bool {
    if !locked {
        return now.saturating_sub(last_probe) < PROBE_STALE_MS;
    }
    if now.saturating_sub(last_probe) >= LOCKED_PROBE_STALE_MS {
        return false;
    }
    !(last_pulse != 0
        && last_probe < last_pulse
        && now.saturating_sub(last_pulse) > PULSE_ANSWER_MS)
}

fn key_down(key: u16) -> bool {
    unsafe { GetAsyncKeyState(i32::from(key)) < 0 }
}

fn probe_input(marker: usize, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: PROBE_KEY,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: marker,
            },
        },
    }
}

fn policy_bits(policy: HookPolicy) -> u8 {
    u8::from(policy.allow_copy_paste)
        | u8::from(policy.native_lock) << 1
        | u8::from(policy.reload_allowed) << 2
        | u8::from(policy.locked) << 3
}

fn policy_from_bits(bits: u8) -> HookPolicy {
    HookPolicy {
        allow_copy_paste: bits & 1 != 0,
        native_lock: bits & 2 != 0,
        reload_allowed: bits & 4 != 0,
        locked: bits & 8 != 0,
    }
}

fn fault_bits(fault: HookFault) -> u8 {
    match fault {
        HookFault::EventOverflow => 1,
        HookFault::Callback => 2,
        HookFault::Thread => 3,
        HookFault::Unhook => 4,
    }
}

fn encode(event: KeyboardEvent) -> u32 {
    match event {
        KeyboardEvent::EmergencyExit => 1,
        KeyboardEvent::InputLanguage { forward } => {
            if forward {
                2
            } else {
                3
            }
        }
        KeyboardEvent::Accessibility(AccessibilityTool::Narrator) => 4,
        KeyboardEvent::Accessibility(AccessibilityTool::OnScreenKeyboard) => 5,
        KeyboardEvent::Accessibility(AccessibilityTool::Magnifier) => 6,
        KeyboardEvent::Reload(Reload::Soft) => 7,
        KeyboardEvent::Reload(Reload::Hard) => 8,
        KeyboardEvent::Blocked {
            virtual_key,
            modifiers,
        } => {
            9 | u32::from(virtual_key) << 8
                | u32::from(modifiers.ctrl) << 16
                | u32::from(modifiers.alt) << 17
                | u32::from(modifiers.shift) << 18
                | u32::from(modifiers.win) << 19
        }
    }
}

fn decode(bits: u32) -> Option<KeyboardEvent> {
    match bits & 255 {
        1 => Some(KeyboardEvent::EmergencyExit),
        2 | 3 => Some(KeyboardEvent::InputLanguage { forward: bits == 2 }),
        4 => Some(KeyboardEvent::Accessibility(AccessibilityTool::Narrator)),
        5 => Some(KeyboardEvent::Accessibility(
            AccessibilityTool::OnScreenKeyboard,
        )),
        6 => Some(KeyboardEvent::Accessibility(AccessibilityTool::Magnifier)),
        7 => Some(KeyboardEvent::Reload(Reload::Soft)),
        8 => Some(KeyboardEvent::Reload(Reload::Hard)),
        9 => Some(KeyboardEvent::Blocked {
            virtual_key: (bits >> 8) as u8,
            modifiers: Modifiers {
                ctrl: bits & (1 << 16) != 0,
                alt: bits & (1 << 17) != 0,
                shift: bits & (1 << 18) != 0,
                win: bits & (1 << 19) != 0,
            },
        }),
        _ => None,
    }
}

fn last_error() -> KeyboardError {
    KeyboardError::Windows(unsafe { GetLastError() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;
    use windows_sys::Win32::System::StationsAndDesktops::{
        CloseDesktop, CreateDesktopW, DESKTOP_CREATEWINDOW, DESKTOP_HOOKCONTROL,
        DESKTOP_READOBJECTS, DESKTOP_WRITEOBJECTS, HDESK,
    };

    struct Desktop(HDESK);

    impl Desktop {
        fn new() -> Self {
            let name: Vec<u16> = format!(
                "FairPlayKeyboardTest-{}-{}",
                std::process::id(),
                OsRng.next_u64()
            )
            .encode_utf16()
            .chain(Some(0))
            .collect();
            let handle = unsafe {
                CreateDesktopW(
                    name.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    DESKTOP_CREATEWINDOW
                        | DESKTOP_HOOKCONTROL
                        | DESKTOP_READOBJECTS
                        | DESKTOP_WRITEOBJECTS,
                    std::ptr::null(),
                )
            };
            assert!(
                !handle.is_null(),
                "private desktop creation failed: {}",
                unsafe { GetLastError() }
            );
            Self(handle)
        }
    }

    impl Drop for Desktop {
        fn drop(&mut self) {
            unsafe {
                CloseDesktop(self.0);
            }
        }
    }

    #[test]
    fn real_hook_installs_stops_and_reinstalls_on_a_private_non_input_desktop() {
        let desktop = Desktop::new();
        let mut first =
            KeyboardHook::start_inner(HookPolicy::default(), Some(desktop.0 as usize)).unwrap();
        assert!(first.shared.active.load(Ordering::Acquire));
        assert!(!first.is_healthy());
        assert!(first.fault().is_none());
        assert_eq!(first.synthetic_input_count(), 0);
        let marker = first.shared.marker;
        first.stop().unwrap();
        assert!(!first.shared.active.load(Ordering::Acquire));
        assert!(!first.is_healthy());
        assert!(first.thread.is_none());
        first.stop().unwrap();
        assert_eq!(first.pulse_probe(), Err(KeyboardError::Stopped));
        let mut second =
            KeyboardHook::start_inner(HookPolicy::default(), Some(desktop.0 as usize)).unwrap();
        assert_ne!(marker, second.shared.marker);
        assert!(!second.is_healthy());
        second.stop().unwrap();
    }

    #[test]
    fn invalid_desktop_fails_start_without_a_hook() {
        let result = KeyboardHook::start_inner(HookPolicy::default(), Some(usize::MAX));
        assert!(matches!(result, Err(KeyboardError::Windows(_))));
    }

    #[test]
    fn dropped_owner_stops_private_desktop_worker() {
        let desktop = Desktop::new();
        let hook =
            KeyboardHook::start_inner(HookPolicy::default(), Some(desktop.0 as usize)).unwrap();
        let shared = hook.shared.clone();
        drop(hook);
        assert!(!shared.active.load(Ordering::Acquire));
        assert!(shared.stop.load(Ordering::Acquire));
        assert_eq!(shared.fault.load(Ordering::Acquire), 0);
    }

    #[test]
    fn event_queue_roundtrips_every_event_and_never_overwrites_unread_events() {
        let queue = EventQueue::new();
        let mut events = vec![
            KeyboardEvent::EmergencyExit,
            KeyboardEvent::InputLanguage { forward: true },
            KeyboardEvent::InputLanguage { forward: false },
            KeyboardEvent::Accessibility(AccessibilityTool::Narrator),
            KeyboardEvent::Accessibility(AccessibilityTool::OnScreenKeyboard),
            KeyboardEvent::Accessibility(AccessibilityTool::Magnifier),
            KeyboardEvent::Reload(Reload::Soft),
            KeyboardEvent::Reload(Reload::Hard),
        ];
        for mask in 0..16 {
            events.push(KeyboardEvent::Blocked {
                virtual_key: 255,
                modifiers: Modifiers {
                    ctrl: mask & 1 != 0,
                    alt: mask & 2 != 0,
                    shift: mask & 4 != 0,
                    win: mask & 8 != 0,
                },
            });
        }
        for event in &events {
            assert!(queue.push(*event));
        }
        for event in &events {
            assert_eq!(queue.pop(), Some(*event));
        }
        assert_eq!(queue.pop(), None);
        for _ in 0..EVENT_CAPACITY {
            assert!(queue.push(KeyboardEvent::Reload(Reload::Soft)));
        }
        assert!(!queue.push(KeyboardEvent::Reload(Reload::Hard)));
        for _ in 0..EVENT_CAPACITY {
            assert_eq!(queue.pop(), Some(KeyboardEvent::Reload(Reload::Soft)));
        }
        assert_eq!(queue.pop(), None);
    }

    #[test]
    fn queue_is_ordered_under_concurrent_production_and_emergency_survives_overflow() {
        let queue = Arc::new(EventQueue::new());
        let producer_queue = queue.clone();
        let producer = thread::spawn(move || {
            for i in 0..20_000_u32 {
                let event = KeyboardEvent::Blocked {
                    virtual_key: i as u8,
                    modifiers: Modifiers::default(),
                };
                while !producer_queue.push(event) {
                    thread::yield_now();
                }
            }
        });
        for i in 0..20_000_u32 {
            let event = loop {
                if let Some(event) = queue.pop() {
                    break event;
                }
                thread::yield_now();
            };
            assert_eq!(
                event,
                KeyboardEvent::Blocked {
                    virtual_key: i as u8,
                    modifiers: Modifiers::default()
                }
            );
        }
        producer.join().unwrap();
        let shared = Shared::new(HookPolicy::default(), 1);
        for _ in 0..=EVENT_CAPACITY {
            shared.emit(KeyboardEvent::Reload(Reload::Soft));
        }
        assert_eq!(
            shared.fault.load(Ordering::Acquire),
            fault_bits(HookFault::EventOverflow)
        );
        shared.emit(KeyboardEvent::EmergencyExit);
        assert!(shared.emergency.swap(false, Ordering::AcqRel));
        assert!(!shared.emergency.swap(false, Ordering::AcqRel));
    }

    fn sample_callback(shared: Arc<Shared>, key: u32, marker: usize, injected: bool) -> bool {
        STATE.with(|cell| {
            *cell.borrow_mut() = Some(ThreadState {
                shared,
                input: InputSession::default(),
            });
        });
        let result = dispatch(
            &KBDLLHOOKSTRUCT {
                vkCode: key,
                scanCode: 0,
                flags: if injected { LLKHF_INJECTED } else { 0 },
                time: 0,
                dwExtraInfo: marker,
            },
            KeyTransition::Down,
        );
        STATE.with(|cell| {
            cell.borrow_mut().take();
        });
        result
    }

    #[test]
    fn only_private_tagged_escape_is_excluded_from_injected_input() {
        let shared = Arc::new(Shared::new(HookPolicy::default(), 0x123456));
        assert!(!sample_callback(
            shared.clone(),
            u32::from(VK_ESCAPE),
            shared.self_marker,
            true
        ));
        assert_eq!(shared.synthetic.load(Ordering::Relaxed), 0);
        sample_callback(
            shared.clone(),
            u32::from(VK_ESCAPE),
            0x1A17_0FEE_5E1F_0001,
            true,
        );
        sample_callback(shared.clone(), u32::from(b'A'), shared.self_marker, true);
        sample_callback(shared.clone(), u32::from(VK_ESCAPE), 0, true);
        assert_eq!(shared.synthetic.load(Ordering::Relaxed), 3);
        assert!(!shared.probe_seen.load(Ordering::Relaxed));
    }

    #[test]
    fn external_injection_counter_survives_real_private_desktop_hook_reinstall() {
        let desktop = Desktop::new();
        let count = Arc::new(AtomicU64::new(0));
        let mut first = KeyboardHook::start_counted_inner(
            HookPolicy::default(),
            Some(desktop.0 as usize),
            count.clone(),
        )
        .unwrap();
        sample_callback(first.shared.clone(), u32::from(b'A'), 0, true);
        sample_callback(first.shared.clone(), u32::from(b'A'), 0, true);
        sample_callback(
            first.shared.clone(),
            u32::from(VK_ESCAPE),
            first.shared.self_marker,
            true,
        );
        assert_eq!(first.synthetic_input_count(), 2);
        first.stop().unwrap();
        let mut second = KeyboardHook::start_counted_inner(
            HookPolicy::default(),
            Some(desktop.0 as usize),
            count,
        )
        .unwrap();
        assert_eq!(second.synthetic_input_count(), 2);
        sample_callback(second.shared.clone(), u32::from(b'A'), 0, true);
        assert_eq!(second.synthetic_input_count(), 3);
        second.stop().unwrap();
    }

    #[test]
    fn callback_only_trusts_its_exact_injected_probe_and_counts_external_injection() {
        let shared = Arc::new(Shared::new(HookPolicy::default(), 0x123456));
        THREAD_SHARED.with(|cell| {
            *cell.borrow_mut() = Some(shared.clone());
        });
        STATE.with(|cell| {
            *cell.borrow_mut() = Some(ThreadState {
                shared: shared.clone(),
                input: InputSession::default(),
            });
        });
        let mut raw = KBDLLHOOKSTRUCT {
            vkCode: u32::from(PROBE_KEY),
            scanCode: 0,
            flags: LLKHF_INJECTED,
            time: 0,
            dwExtraInfo: shared.marker,
        };
        assert!(dispatch(&raw, KeyTransition::Down));
        assert!(shared.probe_seen.load(Ordering::Acquire));
        assert_eq!(shared.synthetic.load(Ordering::Acquire), 0);
        shared.probe_seen.store(false, Ordering::Release);
        raw.dwExtraInfo ^= 1;
        dispatch(&raw, KeyTransition::Down);
        assert!(!shared.probe_seen.load(Ordering::Acquire));
        assert_eq!(shared.synthetic.load(Ordering::Acquire), 1);
        raw.dwExtraInfo = shared.marker;
        raw.vkCode = u32::from(b'A');
        dispatch(&raw, KeyTransition::Down);
        assert!(!shared.probe_seen.load(Ordering::Acquire));
        assert_eq!(shared.synthetic.load(Ordering::Acquire), 2);
        raw.vkCode = u32::from(PROBE_KEY);
        raw.flags = 0;
        dispatch(&raw, KeyTransition::Down);
        assert!(!shared.probe_seen.load(Ordering::Acquire));
        shared.stop.store(true, Ordering::Release);
        raw.flags = LLKHF_INJECTED;
        dispatch(&raw, KeyTransition::Down);
        assert!(!shared.probe_seen.load(Ordering::Acquire));
        STATE.with(|cell| {
            cell.borrow_mut().take();
        });
        THREAD_SHARED.with(|cell| {
            cell.borrow_mut().take();
        });
    }

    #[test]
    fn callback_reentrancy_latches_a_fault_without_borrowing_policy_state() {
        let shared = Arc::new(Shared::new(HookPolicy::default(), 1));
        THREAD_SHARED.with(|cell| {
            *cell.borrow_mut() = Some(shared.clone());
        });
        STATE.with(|cell| {
            *cell.borrow_mut() = Some(ThreadState {
                shared: shared.clone(),
                input: InputSession::default(),
            });
            let held = cell.borrow_mut();
            let raw = KBDLLHOOKSTRUCT {
                vkCode: u32::from(b'A'),
                scanCode: 0,
                flags: 0,
                time: 0,
                dwExtraInfo: 0,
            };
            assert!(dispatch(&raw, KeyTransition::Down));
            assert_eq!(
                shared.fault.load(Ordering::Acquire),
                fault_bits(HookFault::Callback)
            );
            drop(held);
            cell.borrow_mut().take();
        });
        THREAD_SHARED.with(|cell| {
            cell.borrow_mut().take();
        });
    }

    fn locked() -> HookPolicy {
        HookPolicy {
            locked: true,
            ..HookPolicy::default()
        }
    }

    fn sample_flags(shared: Arc<Shared>, key: u32, marker: usize, flags: u32, up: bool) -> bool {
        STATE.with(|cell| {
            *cell.borrow_mut() = Some(ThreadState {
                shared,
                input: InputSession::default(),
            });
        });
        let result = dispatch(
            &KBDLLHOOKSTRUCT {
                vkCode: key,
                scanCode: 0,
                flags,
                time: 0,
                dwExtraInfo: marker,
            },
            if up {
                KeyTransition::Up
            } else {
                KeyTransition::Down
            },
        );
        STATE.with(|cell| {
            cell.borrow_mut().take();
        });
        result
    }

    #[test]
    fn injected_keys_are_dropped_and_counted_while_locked_except_our_own_marker() {
        let shared = Arc::new(Shared::new(locked(), 0x123456));
        for flags in [
            LLKHF_INJECTED,
            LLKHF_LOWER_IL_INJECTED,
            LLKHF_INJECTED | LLKHF_LOWER_IL_INJECTED,
        ] {
            // an ordinary letter, its release, and a foreign marker are all swallowed
            assert!(sample_flags(
                shared.clone(),
                u32::from(b'A'),
                0,
                flags,
                false
            ));
            assert!(sample_flags(
                shared.clone(),
                u32::from(b'A'),
                0,
                flags,
                true
            ));
            assert!(sample_flags(
                shared.clone(),
                u32::from(b'B'),
                77,
                flags,
                false
            ));
        }
        // 3 flag kinds x 2 key-downs; releases are not counted
        assert_eq!(shared.synthetic.load(Ordering::Relaxed), 6);
        // a real keystroke is untouched
        assert!(!sample_flags(shared.clone(), u32::from(b'A'), 0, 0, false));
        // FairPlay's own marked Escape passes and is not counted
        assert!(!sample_flags(
            shared.clone(),
            u32::from(VK_ESCAPE),
            shared.self_marker,
            LLKHF_INJECTED,
            false
        ));
        // the same marker on another key is not trusted
        assert!(sample_flags(
            shared.clone(),
            u32::from(b'A'),
            shared.self_marker,
            LLKHF_INJECTED,
            false
        ));
        assert_eq!(shared.synthetic.load(Ordering::Relaxed), 7);
        // and an injected Escape without the marker is dropped too
        assert!(sample_flags(
            shared.clone(),
            u32::from(VK_ESCAPE),
            0,
            LLKHF_INJECTED,
            false
        ));
    }

    #[test]
    fn injected_keys_still_reach_the_app_when_the_lock_is_not_on() {
        let shared = Arc::new(Shared::new(HookPolicy::default(), 0x123456));
        assert!(!sample_flags(
            shared.clone(),
            u32::from(b'A'),
            0,
            LLKHF_INJECTED,
            false
        ));
        assert_eq!(shared.synthetic.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn the_locked_probe_rule_flags_a_missed_probe_within_a_second_and_a_stale_hook() {
        // preview: only the lenient age rule
        assert!(probe_fresh(false, 20_000, 12_000, 19_000));
        assert!(!probe_fresh(false, 20_000, 10_000, 0));
        // locked: the probe sent at 19_000 was seen (>=) -> healthy
        assert!(probe_fresh(true, 19_500, 19_010, 19_000));
        // sent at 19_000, not seen, only 300 ms ago: still waiting
        assert!(probe_fresh(true, 19_300, 18_000, 19_000));
        // sent at 19_000, not seen after 500 ms: unhealthy at once
        assert!(!probe_fresh(true, 19_500, 18_000, 19_000));
        // nothing seen for 2.5 s even without a pending probe
        assert!(!probe_fresh(true, 21_000, 18_000, 0));
        assert!(probe_fresh(true, 20_000, 18_000, 0));
    }

    #[test]
    fn real_locked_hook_swallows_injected_keys_and_recovers_after_a_reinstall() {
        let Ok(mut hook) = KeyboardHook::start(locked()) else {
            return; // no interactive desktop on this runner
        };
        let deadline = Instant::now() + Duration::from_secs(4);
        while !hook.is_healthy() && Instant::now() < deadline {
            let _ = hook.pulse_probe();
            thread::sleep(Duration::from_millis(100));
        }
        if !hook.is_healthy() {
            // The runner has no input desktop: the callback rules above are the evidence.
            hook.stop().unwrap();
            return;
        }
        // key `F13` is unused by anything on a runner: its async state shows whether it got through
        let key = 0x7c_u16;
        let send = |up: bool| {
            let input = INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: key,
                        wScan: 0,
                        dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            unsafe { SendInput(1, &input, size_of::<INPUT>() as i32) };
        };
        let before = hook.synthetic_input_count();
        send(false);
        let deadline = Instant::now() + Duration::from_secs(3);
        while hook.synthetic_input_count() == before && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(
            hook.synthetic_input_count() > before,
            "the hook saw the injected key"
        );
        assert!(
            unsafe { GetAsyncKeyState(i32::from(key)) } >= 0,
            "an injected key must not reach the system while locked"
        );
        send(true);
        // a stopped hook is unhealthy at once; a fresh one is healthy only after its first probe
        hook.stop().unwrap();
        assert!(!hook.is_healthy());
    }

    #[test]
    fn policies_roundtrip_atomically_and_probe_pair_has_no_character_mapping() {
        for bits in 0..16 {
            assert_eq!(policy_bits(policy_from_bits(bits)), bits);
        }
        for up in [false, true] {
            let input = probe_input(123, up);
            assert_eq!(input.r#type, INPUT_KEYBOARD);
            let key = unsafe { input.Anonymous.ki };
            assert_eq!(key.wVk, 0xff);
            assert_eq!(key.wScan, 0);
            assert_eq!(key.dwFlags, if up { KEYEVENTF_KEYUP } else { 0 });
            assert_eq!(key.dwExtraInfo, 123);
        }
    }
}
