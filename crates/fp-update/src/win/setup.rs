//! The Setup / Uninstall program: reads its own payload, installs per user, installs the WebView2 runtime when it
//! is missing, starts the app; and `Uninstall.exe --uninstall`.
//!
//! [`run`] is the real entry point; [`run_with`] takes the environment (folders, registry root, message boxes,
//! launcher) so the whole flow is tested on Windows against temp folders and an isolated registry key.

use crate::apply::MarkerActivity;
use crate::download::ThreadSleeper;
use crate::error::{Result, UpdateError};
use crate::fsutil::{unix_now, yyyymmdd};
use crate::install::{self, InstallRequest, InstallServices, Installed, Shortcuts};
use crate::paths::Layout;
use crate::payload;
use crate::setup_args::{self, SetupArgs};
use crate::webview2::{self, BOOTSTRAPPER_ARGS, BOOTSTRAPPER_FILE, BOOTSTRAPPER_LINK, HiveReader};
use crate::win::process::{SHELL_INSTANCE_MUTEX, ShellExclusion, WinWaiter};
use crate::win::registry::{WinHiveReader, WinRegistry};
use crate::win::secure_dir::ProtectedDirs;
use crate::win::shortcuts::ShellShortcuts;
use std::fs;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Threading::{
    CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, DETACHED_PROCESS,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_YESNO, MessageBoxW,
};

const TITLE: &str = "FairPlay";
const BOOTSTRAPPER_WAIT: Duration = Duration::from_secs(10 * 60);

pub trait Messages {
    fn info(&self, text: &str);
    fn error(&self, text: &str);
    fn confirm(&self, text: &str) -> bool;
}

pub struct MessageBoxes;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn show(text: &str, flags: u32) -> i32 {
    let (text, title) = (wide(text), wide(TITLE));
    // SAFETY: both strings are NUL-terminated and outlive the call.
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), flags) }
}

impl Messages for MessageBoxes {
    fn info(&self, text: &str) {
        show(text, MB_OK | MB_ICONINFORMATION);
    }
    fn error(&self, text: &str) {
        show(text, MB_OK | MB_ICONERROR);
    }
    fn confirm(&self, text: &str) -> bool {
        show(text, MB_YESNO | MB_ICONQUESTION) == IDYES
    }
}

pub struct SetupEnv {
    pub layout: Layout,
    pub registry: WinRegistry,
    pub hives: Box<dyn HiveReader>,
    pub shortcuts: Box<dyn Shortcuts>,
    pub messages: Box<dyn Messages>,
    /// The running setup / uninstall exe.
    pub me: PathBuf,
    pub temp: PathBuf,
    pub launch: bool,
    /// Run the WebView2 bootstrapper (tests skip it: it needs the network and installs system software).
    pub run_bootstrapper: bool,
    pub instance_mutex: String,
}

impl SetupEnv {
    pub fn real() -> std::io::Result<Self> {
        Ok(Self {
            layout: super::layout()?,
            registry: WinRegistry::new(),
            hives: Box::new(WinHiveReader),
            shortcuts: Box::new(ShellShortcuts),
            messages: Box::new(MessageBoxes),
            me: std::env::current_exe()?,
            temp: std::env::temp_dir(),
            launch: true,
            run_bootstrapper: true,
            instance_mutex: SHELL_INSTANCE_MUTEX.into(),
        })
    }
}

pub fn run(args: &[String]) -> i32 {
    match SetupEnv::real() {
        Ok(mut env) => run_with(&mut env, args),
        Err(_) => environment_failure(args, &MessageBoxes),
    }
}

fn environment_failure(args: &[String], messages: &dyn Messages) -> i32 {
    if !setup_args::parse(args).quiet {
        messages.error("FairPlay could not find your user folders.");
    }
    2
}

fn log(layout: &Layout, line: &str) {
    let dir = layout.data_dir().join("logs");
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    if let Ok(mut file) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("setup.log"))
    {
        let _ = writeln!(file, "{} {line}", yyyymmdd(unix_now()));
    }
}

pub fn run_with(env: &mut SetupEnv, args: &[String]) -> i32 {
    let parsed = setup_args::parse(args);
    let result = if parsed.uninstall_finish {
        finish_uninstall(env, &parsed)
    } else if parsed.uninstall {
        begin_uninstall(env, &parsed)
    } else {
        install_flow(env, &parsed)
    };
    match result {
        Ok(()) => 0,
        Err(error) => {
            log(&env.layout, &format!("failed: {error}"));
            if !parsed.quiet {
                env.messages.error(&friendly(&error));
            }
            1
        }
    }
}

fn friendly(error: &UpdateError) -> String {
    match error {
        UpdateError::Refused(_) => {
            "FairPlay is locked for an exam. Finish the exam first, then run this again.".to_owned()
        }
        UpdateError::WebView2Missing => missing_text(),
        UpdateError::NotNewer => "A newer FairPlay is already installed.".to_owned(),
        UpdateError::Io(_) => format!("{error}.\n\nClose FairPlay and run this again."),
        other => format!("{other}"),
    }
}

fn install_flow(env: &mut SetupEnv, parsed: &SetupArgs) -> Result<()> {
    let mut file = fs::File::open(&env.me)?;
    let split = payload::read_split(&mut file)?;
    let payload_bytes = payload::read_payload(&mut file, &split)?;
    let stub = payload::read_stub(&mut file, &split)?;
    drop(file);
    let activity = MarkerActivity {
        data_dir: env.layout.data_dir(),
    };
    let now = unix_now();
    let installed = {
        let _instance = ShellExclusion::acquire(&env.instance_mutex)?;
        let _gate = fp_windows::lock_marker::OperationGuard::acquire(&env.layout.data_dir())?;
        let mut services = InstallServices {
            registry: &mut env.registry,
            shortcuts: env.shortcuts.as_ref(),
            dirs: &ProtectedDirs,
            activity: &activity,
            sleeper: &ThreadSleeper,
        };
        install::install(
            &env.layout,
            &InstallRequest {
                payload: &payload_bytes,
                stub: &stub,
                desktop_shortcut: !parsed.no_desktop_shortcut,
                today: &yyyymmdd(now),
                now_unix: now,
            },
            &mut services,
        )?
    };
    log(
        &env.layout,
        &format!(
            "installed {} (was {:?})",
            installed.version, installed.previous_kind
        ),
    );
    if !ensure_webview2(env, &installed) {
        return Err(UpdateError::WebView2Missing);
    }
    if env.launch && !parsed.no_launch {
        let exe = env.layout.main_exe();
        let _ = Command::new(&exe)
            .current_dir(env.layout.current())
            .creation_flags(CREATE_NEW_PROCESS_GROUP)
            .spawn();
    }
    Ok(())
}

fn ensure_webview2(env: &SetupEnv, installed: &Installed) -> bool {
    let bytes = installed.bootstrapper.as_deref();
    let plan = webview2::plan(
        env.hives.as_ref(),
        bytes.map(|b| (Path::new(BOOTSTRAPPER_FILE), b)),
        installed.bootstrapper_sha256.as_deref(),
    );
    match plan {
        webview2::Plan::Present { version } => {
            log(&env.layout, &format!("WebView2 {version} present"));
            true
        }
        webview2::Plan::Install { .. } if env.run_bootstrapper => {
            let folder = env
                .temp
                .join(format!("FairPlay-WebView2-{}", std::process::id()));
            let ok = (|| -> std::io::Result<bool> {
                let _parents = super::secure_dir::InstallRootGuard::hold_parents(&folder)?;
                fs::create_dir(&folder)?;
                let result = (|| {
                    let _folder = super::secure_dir::InstallRootGuard::acquire(&folder)?;
                    let exe = folder.join(BOOTSTRAPPER_FILE);
                    let mut file = fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&exe)?;
                    file.write_all(bytes.unwrap_or_default())?;
                    file.sync_all()?;
                    drop(file);
                    let mut child = Command::new(&exe)
                        .args(BOOTSTRAPPER_ARGS)
                        .creation_flags(CREATE_NO_WINDOW)
                        .spawn()?;
                    let started = Instant::now();
                    loop {
                        if child.try_wait()?.is_some() {
                            break;
                        }
                        if started.elapsed() > BOOTSTRAPPER_WAIT {
                            let _ = child.kill();
                            let _ = child.wait();
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(500));
                    }
                    Ok(webview2::runtime_version(env.hives.as_ref()).is_some())
                })();
                let _ = fs::remove_dir_all(&folder);
                result
            })()
            .unwrap_or(false);
            log(
                &env.layout,
                &format!("WebView2 bootstrapper finished, runtime present: {ok}"),
            );
            ok
        }
        webview2::Plan::Install { .. } => {
            log(&env.layout, "WebView2 missing (bootstrapper skipped)");
            false
        }
        webview2::Plan::Missing | webview2::Plan::Refused => {
            log(&env.layout, "WebView2 missing and no usable bootstrapper");
            false
        }
    }
}

fn missing_text() -> String {
    format!(
        "FairPlay is installed, but the Microsoft Edge WebView2 runtime is missing and could not be installed.\n\nInstall it from {BOOTSTRAPPER_LINK} and start FairPlay again."
    )
}

fn begin_uninstall(env: &mut SetupEnv, parsed: &SetupArgs) -> Result<()> {
    if !parsed.quiet
        && !env.messages.confirm(
            "Remove FairPlay from this PC?\n\nYour exam records and lock state stay on this PC.",
        )
    {
        return Ok(());
    }
    if crate::paths::is_inside(&env.me, &env.layout.root()) {
        // This exe lives in the folder that is about to be deleted: continue from a copy in the temp folder.
        let copy = env
            .temp
            .join(format!("FairPlay-Uninstall-{}.exe", std::process::id()));
        fs::copy(&env.me, &copy)?;
        let mut command = Command::new(&copy);
        command
            .args([
                "--uninstall-finish",
                "--quiet",
                "--wait-pid",
                &std::process::id().to_string(),
            ])
            .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
        if !parsed.quiet {
            // keep the final report (success or error) visible
            command.args(["--silent"]);
        }
        command.spawn()?;
        return Ok(());
    }
    do_uninstall(env, parsed)
}

fn finish_uninstall(env: &mut SetupEnv, parsed: &SetupArgs) -> Result<()> {
    if parsed.wait_pid != 0 {
        use crate::apply::ParentWaiter;
        WinWaiter.wait_exit(parsed.wait_pid, Duration::from_secs(30));
    }
    let result = do_uninstall(env, parsed);
    if result.is_ok() {
        // this copy is in %TEMP%: remove it once it has exited
        let me = env.me.display().to_string();
        let _ = Command::new("cmd.exe")
            .raw_arg(format!(
                "/S /C \"ping -n 3 127.0.0.1 >nul & del /F /Q \"{me}\"\""
            ))
            .creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW)
            .spawn();
    }
    result
}

fn do_uninstall(env: &mut SetupEnv, parsed: &SetupArgs) -> Result<()> {
    let _instance = ShellExclusion::acquire(&env.instance_mutex)?;
    let _gate = fp_windows::lock_marker::OperationGuard::acquire(&env.layout.data_dir())?;
    let activity = MarkerActivity {
        data_dir: env.layout.data_dir(),
    };
    crate::stage::SecureDirs::create_private(&ProtectedDirs, &env.layout.root())?;
    let outcome = install::uninstall(&env.layout, &mut env.registry, &activity)?;
    log(
        &env.layout,
        &format!(
            "uninstalled (installer file left behind: {})",
            outcome.self_left_behind
        ),
    );
    if !parsed.quiet && parsed.silent {
        env.messages.info("FairPlay was removed.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack;
    use crate::paths::KnownFolders;
    use crate::registry_plan::{self, Registry, Value};
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[derive(Clone, Default)]
    struct Recorder(Rc<RefCell<Vec<String>>>);

    impl Messages for Recorder {
        fn info(&self, text: &str) {
            self.0.borrow_mut().push(format!("info: {text}"));
        }
        fn error(&self, text: &str) {
            self.0.borrow_mut().push(format!("error: {text}"));
        }
        fn confirm(&self, text: &str) -> bool {
            self.0.borrow_mut().push(format!("confirm: {text}"));
            true
        }
    }

    struct NoWebView;
    impl HiveReader for NoWebView {
        fn read_string(&self, _: webview2::Hive, _: &str, _: &str) -> Option<String> {
            None
        }
    }

    struct HasWebView;
    impl HiveReader for HasWebView {
        fn read_string(&self, _: webview2::Hive, _: &str, _: &str) -> Option<String> {
            Some("131.0.0.1".into())
        }
    }

    static N: AtomicU32 = AtomicU32::new(0);

    /// Real files, a real `.lnk` through the shell, and a registry root that is unique to this test.
    fn env_in(
        base: &Path,
        setup_exe: PathBuf,
        hives: Box<dyn HiveReader>,
        messages: Recorder,
    ) -> SetupEnv {
        let reg_prefix = format!(
            "Software\\FairPlayUpdateTest-setup-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        );
        SetupEnv {
            layout: Layout::new(KnownFolders {
                local_app_data: base.join("Local"),
                start_menu_programs: base.join("Programs"),
                desktop: base.join("Desktop"),
            }),
            registry: WinRegistry::with_prefix(&reg_prefix),
            hives,
            shortcuts: Box::new(ShellShortcuts),
            messages: Box::new(messages),
            me: setup_exe,
            temp: base.join("Temp"),
            launch: false,
            run_bootstrapper: false,
            instance_mutex: format!(r"Local\{reg_prefix}"),
        }
    }

    fn build_setup(base: &Path, version: &str, with_bootstrapper: bool) -> PathBuf {
        let app = base.join(format!("app-{version}"));
        fs::create_dir_all(app.join("app-assets")).unwrap();
        fs::write(app.join("FairPlay.Shell.exe"), format!("shell {version}")).unwrap();
        fs::write(app.join("FairPlay.Watchdog.exe"), b"dog").unwrap();
        fs::write(app.join("app-assets").join("manifest.json"), b"{}").unwrap();
        let stub = base.join("stub.exe");
        fs::write(&stub, b"MZ setup stub").unwrap();
        let boot = base.join("boot.exe");
        fs::write(&boot, b"BOOT").unwrap();
        let out = base.join(format!("out-{version}"));
        let args = pack::PackArgs {
            app_dir: app,
            version: version.into(),
            stub,
            out: out.clone(),
            bootstrapper: with_bootstrapper.then_some(boot),
            velopack_dir: None,
            budget: pack::BUDGET_BYTES,
        };
        pack::run(&args).unwrap();
        out.join(pack::SETUP_NAME)
    }

    fn scratch(tag: &str) -> PathBuf {
        let base =
            std::env::temp_dir().join(format!("fp-update-setup-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        base
    }

    #[test]
    fn environment_failure_respects_quiet_before_setup_environment_exists() {
        let messages = Recorder::default();
        assert_eq!(environment_failure(&["--quiet".into()], &messages), 2);
        assert!(messages.0.borrow().is_empty());
        assert_eq!(environment_failure(&[], &messages), 2);
        assert_eq!(messages.0.borrow().len(), 1);
        assert!(messages.0.borrow()[0].contains("user folders"));
    }

    #[test]
    fn install_then_uninstall_end_to_end_with_real_files_registry_and_shortcuts() {
        let base = scratch("e2e");
        let setup = build_setup(&base, "0.9.0", true);
        let messages = Recorder::default();
        let mut env = env_in(&base, setup, Box::new(HasWebView), messages.clone());
        // data of the "old" app that must survive
        fs::create_dir_all(env.layout.data_dir()).unwrap();
        fs::write(env.layout.data_dir().join("offline-answer.dat"), b"sealed").unwrap();
        env.registry
            .set(
                r"Software\FairPlay\Preferences",
                Some("state"),
                &Value::Str("counters".into()),
            )
            .unwrap();

        let native = env.layout.data_dir().join("native-lock.dat");
        fs::write(&native, b"protected saved lock").unwrap();
        assert_eq!(run_with(&mut env, &[]), 1);
        assert!(!env.layout.main_exe().exists());
        assert_eq!(fs::read(&native).unwrap(), b"protected saved lock");
        fs::remove_file(native).unwrap();
        let key = r"Software\FairPlay\NativeLock";
        env.registry
            .set(key, Some("state"), &Value::Str("saved native lock".into()))
            .unwrap();
        assert_eq!(run_with(&mut env, &[]), 1);
        assert!(!env.layout.main_exe().exists());
        assert_eq!(
            env.registry
                .get_string(key, Some("state"))
                .unwrap()
                .as_deref(),
            Some("saved native lock")
        );
        env.registry
            .set(key, Some("state"), &Value::Dword(0))
            .unwrap();
        assert_eq!(run_with(&mut env, &[]), 1);
        assert!(!env.layout.main_exe().exists());
        env.registry.delete_tree(key).unwrap();
        messages.0.borrow_mut().clear();
        assert_eq!(run_with(&mut env, &[]), 0, "{:?}", messages.0.borrow());
        let l = env.layout.clone();
        assert_eq!(fs::read_to_string(l.main_exe()).unwrap(), "shell 0.9.0");
        assert_eq!(fs::read(l.uninstaller()).unwrap(), b"MZ setup stub");
        assert!(l.start_menu_shortcut().is_file() && l.desktop_shortcut().is_file());
        assert!(registry_plan::protocol_is_ours(&env.registry, &l.main_exe()).unwrap());
        assert_eq!(
            env.registry
                .get_string(registry_plan::UNINSTALL_KEY, Some("DisplayVersion"))
                .unwrap()
                .as_deref(),
            Some("0.9.0")
        );
        assert!(messages.0.borrow().is_empty());

        // a second run of the same setup is a repair and keeps everything
        assert_eq!(run_with(&mut env, &["--no-desktop-shortcut".to_owned()]), 0);

        // uninstall from outside the install folder (the temp-copy step is skipped when not inside the root)
        let un = vec!["--uninstall".to_owned(), "--quiet".to_owned()];
        assert_eq!(run_with(&mut env, &un), 0);
        assert!(!l.root().exists());
        assert!(!l.start_menu_shortcut().exists() && !l.desktop_shortcut().exists());
        assert!(!registry_plan::protocol_is_ours(&env.registry, &l.main_exe()).unwrap());
        assert_eq!(
            fs::read(l.data_dir().join("offline-answer.dat")).unwrap(),
            b"sealed"
        );
        assert_eq!(
            env.registry
                .get_string(r"Software\FairPlay\Preferences", Some("state"))
                .unwrap()
                .as_deref(),
            Some("counters")
        );
        env.registry.delete_prefix().unwrap();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn missing_webview2_returns_failure_but_retains_the_install_for_repair() {
        let base = scratch("wv2");
        let setup = build_setup(&base, "0.9.0", false);
        let messages = Recorder::default();
        let mut env = env_in(&base, setup, Box::new(NoWebView), messages.clone());
        assert_eq!(run_with(&mut env, &[]), 1);
        assert!(env.layout.main_exe().is_file());
        assert!(messages.0.borrow()[0].contains("WebView2"));
        env.registry.delete_prefix().unwrap();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn quiet_missing_webview2_never_displays_a_modal_or_reports_success() {
        for (tag, bundled, execute) in [
            ("quiet-missing-webview", false, false),
            ("quiet-skipped-webview", true, false),
            ("quiet-failed-webview", true, true),
        ] {
            let base = scratch(tag);
            let setup = build_setup(&base, "0.9.0", bundled);
            let messages = Recorder::default();
            let mut env = env_in(&base, setup, Box::new(NoWebView), messages.clone());
            env.run_bootstrapper = execute;
            assert_eq!(run_with(&mut env, &["--quiet".into()]), 1);
            assert!(messages.0.borrow().is_empty());
            assert!(env.layout.main_exe().is_file());
            assert!(
                fs::read_to_string(env.layout.data_dir().join("logs/setup.log"))
                    .unwrap()
                    .contains("Microsoft Edge WebView2 runtime is missing")
            );
            env.hives = Box::new(HasWebView);
            assert_eq!(run_with(&mut env, &["--quiet".into()]), 0);
            assert!(messages.0.borrow().is_empty());
            env.registry.delete_prefix().unwrap();
            fs::remove_dir_all(base).unwrap();
        }
    }

    #[test]
    fn bootstrapper_preserves_preexisting_temporary_directory_and_linked_files() {
        let base = scratch("occupied-bootstrapper");
        let setup = build_setup(&base, "0.9.0", true);
        let messages = Recorder::default();
        let mut env = env_in(&base, setup, Box::new(NoWebView), messages.clone());
        env.run_bootstrapper = true;
        let folder = env
            .temp
            .join(format!("FairPlay-WebView2-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let original = base.join("original");
        fs::write(&original, b"preserve existing data").unwrap();
        fs::hard_link(&original, folder.join(BOOTSTRAPPER_FILE)).unwrap();
        fs::write(folder.join("unrelated"), b"keep").unwrap();
        assert_eq!(run_with(&mut env, &["--quiet".into()]), 1);
        assert!(messages.0.borrow().is_empty());
        assert_eq!(fs::read(&original).unwrap(), b"preserve existing data");
        assert_eq!(
            fs::read(folder.join(BOOTSTRAPPER_FILE)).unwrap(),
            b"preserve existing data"
        );
        assert_eq!(fs::read(folder.join("unrelated")).unwrap(), b"keep");
        env.registry.delete_prefix().unwrap();
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn bootstrapper_preserves_preexisting_temporary_junction() {
        let base = scratch("junction-bootstrapper");
        let setup = build_setup(&base, "0.9.0", true);
        let messages = Recorder::default();
        let mut env = env_in(&base, setup, Box::new(NoWebView), messages.clone());
        env.run_bootstrapper = true;
        fs::create_dir_all(&env.temp).unwrap();
        let folder = env
            .temp
            .join(format!("FairPlay-WebView2-{}", std::process::id()));
        let original = base.join("original");
        fs::create_dir(&original).unwrap();
        fs::write(original.join(BOOTSTRAPPER_FILE), b"preserve existing data").unwrap();
        crate::testutil::directory_link(&original, &folder);
        assert_eq!(run_with(&mut env, &["--quiet".into()]), 1);
        assert!(messages.0.borrow().is_empty());
        assert_eq!(
            fs::read(original.join(BOOTSTRAPPER_FILE)).unwrap(),
            b"preserve existing data"
        );
        assert!(folder.exists());
        crate::testutil::remove_directory_link(&folder);
        env.registry.delete_prefix().unwrap();
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn bootstrapper_refuses_redirected_temp_parent_before_creating_files() {
        let base = scratch("junction-bootstrapper-parent");
        let setup = build_setup(&base, "0.9.0", true);
        let messages = Recorder::default();
        let mut env = env_in(&base, setup, Box::new(NoWebView), messages.clone());
        env.run_bootstrapper = true;
        let original = base.join("original");
        fs::create_dir(&original).unwrap();
        fs::write(original.join("keep"), b"preserve existing data").unwrap();
        crate::testutil::directory_link(&original, &env.temp);
        assert_eq!(run_with(&mut env, &["--quiet".into()]), 1);
        assert!(messages.0.borrow().is_empty());
        assert_eq!(
            fs::read(original.join("keep")).unwrap(),
            b"preserve existing data"
        );
        assert_eq!(fs::read_dir(&original).unwrap().count(), 1);
        crate::testutil::remove_directory_link(&env.temp);
        env.registry.delete_prefix().unwrap();
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_corrupted_setup_changes_nothing_and_says_so() {
        let base = scratch("bad");
        let setup = build_setup(&base, "0.9.0", false);
        let mut bytes = fs::read(&setup).unwrap();
        bytes[20] ^= 0xFF;
        fs::write(&setup, bytes).unwrap();
        let messages = Recorder::default();
        let mut env = env_in(&base, setup, Box::new(HasWebView), messages.clone());
        assert_eq!(run_with(&mut env, &[]), 1);
        assert!(!env.layout.root().exists());
        assert!(messages.0.borrow()[0].starts_with("error"));
        env.registry.delete_prefix().unwrap();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn quiet_failed_install_returns_an_error_without_an_unattended_modal() {
        let base = scratch("quiet-refusal");
        let setup = build_setup(&base, "0.9.0", false);
        let messages = Recorder::default();
        let mut env = env_in(&base, setup, Box::new(HasWebView), messages.clone());
        fs::create_dir_all(env.layout.data_dir()).unwrap();
        fs::write(env.layout.data_dir().join("locked.marker"), b"fixture").unwrap();
        assert_eq!(
            run_with(&mut env, &["--quiet".into(), "--no-launch".into()]),
            1
        );
        assert!(messages.0.borrow().is_empty());
        assert!(!env.layout.main_exe().exists());
        env.registry.delete_prefix().unwrap();
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn install_and_uninstall_are_refused_while_an_exam_is_locked() {
        let base = scratch("lock");
        let setup = build_setup(&base, "0.9.0", false);
        let messages = Recorder::default();
        let mut env = env_in(&base, setup, Box::new(HasWebView), messages.clone());
        assert_eq!(run_with(&mut env, &[]), 0);
        fs::write(env.layout.data_dir().join("locked.marker"), b"{}").unwrap();
        assert_eq!(
            run_with(&mut env, &["--uninstall".to_owned(), "--quiet".to_owned()]),
            1
        );
        assert!(env.layout.main_exe().is_file());
        assert_eq!(run_with(&mut env, &[]), 1);
        assert!(
            messages
                .0
                .borrow()
                .iter()
                .any(|m| m.contains("locked for an exam"))
        );
        env.registry.delete_prefix().unwrap();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn installer_and_uninstaller_respect_live_exam_operation_guard() {
        let base = scratch("operation-gate");
        let setup = build_setup(&base, "0.9.0", false);
        let messages = Recorder::default();
        let mut env = env_in(&base, setup, Box::new(HasWebView), messages);
        let guard =
            fp_windows::lock_marker::OperationGuard::acquire(&env.layout.data_dir()).unwrap();
        assert_eq!(run_with(&mut env, &[]), 1);
        assert!(!env.layout.main_exe().exists());
        drop(guard);
        assert_eq!(run_with(&mut env, &[]), 0);
        let guard =
            fp_windows::lock_marker::OperationGuard::acquire(&env.layout.data_dir()).unwrap();
        let uninstall = ["--uninstall".into(), "--quiet".into()];
        assert_eq!(run_with(&mut env, &uninstall), 1);
        assert!(env.layout.main_exe().is_file());
        drop(guard);
        assert_eq!(run_with(&mut env, &uninstall), 0);
        assert!(!env.layout.main_exe().exists());
        env.registry.delete_prefix().unwrap();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn setup_and_uninstall_exclude_existing_csharp_and_rust_shells() {
        let base = scratch("shell-exclusion");
        let setup = build_setup(&base, "0.9.0", false);
        let mut env = env_in(&base, setup, Box::new(HasWebView), Recorder::default());
        let shell = ShellExclusion::acquire(&env.instance_mutex).unwrap();
        assert_eq!(run_with(&mut env, &[]), 1);
        assert!(!env.layout.main_exe().exists());
        drop(shell);
        assert_eq!(run_with(&mut env, &[]), 0);
        let shell = ShellExclusion::acquire(&env.instance_mutex).unwrap();
        assert_eq!(
            run_with(&mut env, &["--uninstall".into(), "--quiet".into()]),
            1
        );
        assert!(env.layout.main_exe().is_file());
        assert!(registry_plan::protocol_is_ours(&env.registry, &env.layout.main_exe()).unwrap());
        drop(shell);
        assert_eq!(
            run_with(&mut env, &["--uninstall".into(), "--quiet".into()]),
            0
        );
        env.registry.delete_prefix().unwrap();
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_running_app_blocks_the_uninstall_without_half_removing_it() {
        let base = scratch("running");
        let setup = build_setup(&base, "0.9.0", false);
        let messages = Recorder::default();
        let mut env = env_in(&base, setup, Box::new(HasWebView), messages.clone());
        assert_eq!(run_with(&mut env, &[]), 0);
        // hold the main exe open without sharing delete access, like a running process does
        use std::os::windows::fs::OpenOptionsExt;
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(env.layout.main_exe())
            .unwrap();
        assert_eq!(
            run_with(&mut env, &["--uninstall".to_owned(), "--quiet".to_owned()]),
            1
        );
        assert!(registry_plan::protocol_is_ours(&env.registry, &env.layout.main_exe()).unwrap());
        assert!(env.layout.uninstaller().is_file());
        drop(held);
        assert_eq!(
            run_with(&mut env, &["--uninstall".to_owned(), "--quiet".to_owned()]),
            0
        );
        env.registry.delete_prefix().unwrap();
        let _ = fs::remove_dir_all(&base);
    }
}
