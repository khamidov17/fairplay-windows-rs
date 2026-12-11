#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    windows_test::run();
}

#[cfg(windows)]
mod windows_test {
    use fp_core::outbox::Store;
    use fp_core::watchdog::{Ready, RestartMode};
    use fp_windows::helper_launch::{HelperPin, VerifiedHelper};
    use fp_windows::runtime::{ApplicationLease, ProcessWatch};
    use rand_core::{OsRng, RngCore};
    use sha2::{Digest, Sha256};
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    const ROOT: &str = "FAIRPLAY_WATCHDOG_TEST_ROOT";
    const MODE: &str = "FAIRPLAY_WATCHDOG_TEST_MODE";
    const GENERATION: u64 = 918;

    struct Fixture(PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    struct ChildGuard(Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn wait_file(path: &Path, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while !path.is_file() {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {}",
                path.display()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn write_atomic(path: &Path, bytes: &[u8]) {
        let temporary = path.with_extension("writing");
        std::fs::write(&temporary, bytes).unwrap();
        std::fs::rename(temporary, path).unwrap();
    }

    fn act_parent(root: &Path, mode: &str) {
        if root.join("parent-ready").exists() {
            let args: Vec<String> = std::env::args().skip(1).collect();
            write_atomic(
                &root.join("relaunched"),
                &serde_json::to_vec(&args).unwrap(),
            );
            // a real app signals once its own lock is in force
            if mode.ends_with("-confirm") {
                assert!(
                    fp_windows::relock_confirm::signal_from_env(),
                    "the relaunched app was not given a confirmation token"
                );
                write_atomic(&root.join("confirmed"), b"1");
            }
            return;
        }
        assert_eq!(
            std::env::args().skip(1).collect::<Vec<_>>(),
            ["--test-parent"]
        );
        let state = root.join("state");
        let lease = ApplicationLease::acquire(&state).unwrap();
        let image = root.join("watchdog.exe");
        let pin = HelperPin::sha256(Sha256::digest(std::fs::read(&image).unwrap()).into());
        let child = VerifiedHelper::open(&image, pin)
            .unwrap()
            .launch(&lease, GENERATION)
            .unwrap();
        if mode.starts_with("managed") {
            let owner = lease.owner();
            let marker = serde_json::json!({
                "ServerUrl": "https://untrusted-marker.example/",
                "AttemptId": "watchdog-test-attempt", "Token": "private-watchdog-test-token",
                "Session": "private-test-session", "OwnerPid": owner.pid(),
                "OwnerStartTicks": owner.creation_filetime() + 504_911_232_000_000_000u64,
                "LockGeneration": GENERATION,
            });
            fp_windows::state_files::StateFiles::new(state.clone())
                .write("locked.marker", &serde_json::to_vec(&marker).unwrap())
                .unwrap();
        }
        let restart = match mode {
            "site" => Some(RestartMode::Site),
            "managed" | "managed-confirm" | "managed-tamper" | "managed-disarmed" => {
                Some(RestartMode::Managed)
            }
            "native" | "native-confirm" | "disarmed" => Some(RestartMode::Native),
            "prelock" => None,
            _ => panic!("unknown test mode"),
        };
        if let Some(restart) = restart {
            child.arm_restart(restart).unwrap();
        }
        if matches!(mode, "disarmed" | "managed-disarmed") {
            child.disarm_restart().unwrap();
        }
        if mode.starts_with("managed") {
            std::thread::sleep(Duration::from_millis(750));
        }
        write_atomic(
            &root.join("parent-ready"),
            &child.readiness().encode().unwrap(),
        );
        if matches!(mode, "managed-tamper" | "managed-disarmed") {
            wait_file(&root.join("remove-marker"), Duration::from_secs(20));
            let deadline = Instant::now() + Duration::from_secs(2);
            while let Err(error) = std::fs::remove_file(state.join("locked.marker")) {
                assert!(Instant::now() < deadline, "marker removal failed: {error}");
                std::thread::sleep(Duration::from_millis(20));
            }
            write_atomic(&root.join("marker-removed"), b"removed");
        }
        wait_file(&root.join("die"), Duration::from_secs(20));
        std::process::exit(9);
    }

    fn scenario(mode: &str) {
        let root = std::env::temp_dir().join(format!(
            "FairPlay-watchdog-crash-{}-{}",
            std::process::id(),
            OsRng.next_u64()
        ));
        std::fs::create_dir(&root).unwrap();
        let fixture = Fixture(root);
        std::fs::create_dir(fixture.0.join("state")).unwrap();
        let parent_image = fixture.0.join("parent.exe");
        std::fs::copy(std::env::current_exe().unwrap(), &parent_image).unwrap();
        std::fs::copy(
            env!("CARGO_BIN_EXE_fairplay-watchdog-development"),
            fixture.0.join("watchdog.exe"),
        )
        .unwrap();
        let mut parent = ChildGuard(
            Command::new(parent_image)
                .arg("--test-parent")
                // an unconfirmed relaunch must fall back to ordinary recovery quickly in tests
                .env("FAIRPLAY_RELOCK_WAIT_MS", "1500")
                .env(ROOT, &fixture.0)
                .env(MODE, mode)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::inherit())
                .spawn()
                .unwrap(),
        );
        wait_file(&fixture.0.join("parent-ready"), Duration::from_secs(10));
        let ready = Ready::decode(&std::fs::read(fixture.0.join("parent-ready")).unwrap()).unwrap();
        let helper = ProcessWatch::open(ready.helper_pid).unwrap();
        assert_eq!(
            helper.identity().creation_filetime(),
            ready.helper_creation_filetime
        );
        assert_eq!(ready.owner.pid, parent.0.id());
        if matches!(mode, "managed-tamper" | "managed-disarmed") {
            std::fs::write(fixture.0.join("remove-marker"), b"remove").unwrap();
            wait_file(&fixture.0.join("marker-removed"), Duration::from_secs(3));
            if mode == "managed-tamper" {
                let deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    let snapshot = fp_windows::outbox_store::WindowsOutboxStore::open(
                        fixture.0.join("state/event-outbox.dat"),
                    )
                    .and_then(|mut store| store.load());
                    if snapshot.is_ok_and(|snapshot| snapshot.pending() == 1) {
                        break;
                    }
                    assert!(
                        Instant::now() < deadline,
                        "missing marker report not queued while parent alive"
                    );
                    std::thread::sleep(Duration::from_millis(25));
                }
                assert!(parent.0.try_wait().unwrap().is_none());
                assert!(!helper.has_exited().unwrap());
            } else {
                std::thread::sleep(Duration::from_millis(1250));
            }
        }
        std::fs::write(fixture.0.join("die"), b"exit").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = parent.0.try_wait().unwrap() {
                assert_eq!(status.code(), Some(9));
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(helper.wait_for_exit(Duration::from_secs(10)).unwrap());
        let confirm = mode.ends_with("-confirm");
        // confirmed: the relaunched app holds the lock, physical recovery is skipped (exit 14);
        // unconfirmed: ordinary recovery, exit 10 as before
        assert_eq!(
            helper.exit_code().unwrap(),
            Some(if confirm { 14 } else { 10 }),
            "mode {mode}"
        );
        assert_eq!(fixture.0.join("confirmed").exists(), confirm);
        if matches!(mode, "prelock" | "disarmed" | "managed-disarmed") {
            assert!(!fixture.0.join("relaunched").exists());
        } else {
            wait_file(&fixture.0.join("relaunched"), Duration::from_secs(5));
            let args: Vec<String> =
                serde_json::from_slice(&std::fs::read(fixture.0.join("relaunched")).unwrap())
                    .unwrap();
            assert_eq!(
                args,
                if mode.starts_with("native") {
                    vec!["--relock"]
                } else {
                    vec![]
                }
            );
        }
        let mut outbox = fp_windows::outbox_store::WindowsOutboxStore::open(
            fixture.0.join("state/event-outbox.dat"),
        )
        .unwrap();
        let snapshot = outbox.load().unwrap();
        assert_eq!(
            snapshot.pending(),
            match mode {
                "managed" | "managed-confirm" => 1,
                "managed-tamper" => 2,
                _ => 0,
            }
        );
        if matches!(mode, "managed" | "managed-confirm" | "managed-tamper") {
            let decoded: serde_json::Value =
                serde_json::from_slice(&snapshot.encode().unwrap()).unwrap();
            let events = decoded["entries"].as_array().unwrap();
            assert_eq!(
                events.last().unwrap()["event"]["kind"],
                "watchdog_app_killed"
            );
            if mode == "managed-tamper" {
                assert_eq!(events[0]["event"]["kind"], "win_watchdog_missing");
            }
        }
        println!("watchdog process scenario passed: {mode}");
    }

    pub fn run() {
        if let Some(root) = std::env::var_os(ROOT) {
            let root = PathBuf::from(root);
            assert!(root.is_absolute() && root.is_dir());
            act_parent(&root, &std::env::var(MODE).unwrap());
            return;
        }
        for mode in [
            "prelock",
            "site",
            "native",
            "native-confirm",
            "managed",
            "managed-confirm",
            "disarmed",
            "managed-tamper",
            "managed-disarmed",
        ] {
            scenario(mode);
        }
    }
}
