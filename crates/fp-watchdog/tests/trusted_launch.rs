#![cfg(windows)]

use fp_core::watchdog::Ready;
use fp_windows::{
    helper_launch::{HelperPin, VerifiedHelper},
    runtime::{ApplicationLease, ProcessWatch},
};
use rand_core::{OsRng, RngCore};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::Read,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "FairPlay launch 学生 {} {}",
            std::process::id(),
            OsRng.next_u64()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn image(&self) -> PathBuf {
        let directory = self.0.join("helper files");
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("fairplay-watchdog-development.exe");
        std::fs::copy(env!("CARGO_BIN_EXE_fairplay-watchdog-development"), &path).unwrap();
        path
    }
    fn state(&self) -> PathBuf {
        let path = self.0.join("state files 学生");
        std::fs::create_dir_all(&path).unwrap();
        path
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn pin(path: &Path) -> HelperPin {
    let mut file = File::open(path).unwrap();
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 65_536];
    loop {
        let size = file.read(&mut buffer).unwrap();
        if size == 0 {
            break;
        }
        hash.update(&buffer[..size]);
    }
    HelperPin::sha256(hash.finalize().into())
}

#[test]
fn trusted_real_helper_returns_bound_readiness_and_releases_cleanly() {
    let fixture = Fixture::new();
    let image = fixture.image();
    let state = fixture.state();
    let lease = ApplicationLease::acquire(&state).unwrap();
    assert_eq!(lease.directory(), std::fs::canonicalize(&state).unwrap());
    let helper = VerifiedHelper::open(&image, pin(&image)).unwrap();
    let child = helper.launch(&lease, 701).unwrap();
    let ready = child.readiness();
    let process = ProcessWatch::open(ready.helper_pid).unwrap();
    assert!(ready.matches(
        fp_core::recovery::Owner {
            pid: lease.owner().pid(),
            creation_filetime: lease.owner().creation_filetime(),
            generation: 701
        },
        process.identity().pid(),
        process.identity().creation_filetime()
    ));
    assert!(child.is_running().unwrap());
    child.release().unwrap();
    assert!(process.wait_for_exit(Duration::from_secs(1)).unwrap());
    assert_eq!(process.exit_code().unwrap(), Some(0));
    assert!(!state.join("policy-journal.dat").exists());
    assert!(!state.join("policy-journal.gate").exists());
}

#[test]
fn trusted_helper_launches_and_releases_on_a_worker_with_the_main_thread_lease_held() {
    let fixture = Fixture::new();
    let image = fixture.image();
    let state = fixture.state();
    let lease = ApplicationLease::acquire(&state).unwrap();
    let identity = lease.identity();
    let child = std::thread::spawn(move || {
        VerifiedHelper::open(&image, pin(&image))
            .unwrap()
            .launch_with_identity(&identity, 704)
            .unwrap()
    })
    .join()
    .unwrap();
    assert_eq!(child.readiness().owner.generation, 704);
    assert_eq!(child.readiness().owner.pid, lease.owner().pid());
    assert!(child.is_running().unwrap());
    std::thread::spawn(move || child.release().unwrap())
        .join()
        .unwrap();
}

#[test]
fn held_image_and_parent_cannot_be_mutated_or_renamed_before_launch() {
    let fixture = Fixture::new();
    let image = fixture.image();
    let verified = VerifiedHelper::open(&image, pin(&image)).unwrap();
    assert!(OpenOptions::new().write(true).open(&image).is_err());
    assert!(std::fs::rename(&image, image.with_extension("moved")).is_err());
    let parent = image.parent().unwrap();
    let renamed = fixture.0.join("moved files");
    assert!(std::fs::rename(parent, &renamed).is_err());
    drop(verified);
    std::fs::rename(parent, &renamed).unwrap();
    std::fs::rename(&renamed, parent).unwrap();
}

#[test]
fn wrong_hash_architecture_relative_path_and_junction_are_refused() {
    let fixture = Fixture::new();
    let image = fixture.image();
    let expected = pin(&image);
    assert!(VerifiedHelper::open(&image, HelperPin::sha256([0; 32])).is_err());
    assert!(
        VerifiedHelper::open(Path::new("fairplay-watchdog-development.exe"), expected).is_err()
    );
    let mut bytes = std::fs::read(&image).unwrap();
    let offset = u32::from_le_bytes(bytes[60..64].try_into().unwrap()) as usize;
    bytes[offset + 4..offset + 6].copy_from_slice(&0x14cu16.to_le_bytes());
    let wrong = fixture.0.join("wrong-architecture.exe");
    std::fs::write(&wrong, bytes).unwrap();
    assert!(VerifiedHelper::open(&wrong, pin(&wrong)).is_err());
    let junction = fixture.0.join("linked files");
    let output = Command::new("cmd")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(&junction)
        .arg(image.parent().unwrap())
        .output()
        .unwrap();
    assert!(output.status.success(), "private junction fixture failed");
    assert!(VerifiedHelper::open(&junction.join(image.file_name().unwrap()), expected).is_err());
    std::fs::remove_dir(junction).unwrap();
}

struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn dropped_launcher_preserves_supervision_until_owned_parent_exits() {
    const CHILD: &str = "FAIRPLAY_TRUSTED_LAUNCH_PARENT";
    if let Some(root) = std::env::var_os(CHILD) {
        let root = PathBuf::from(root);
        let state = root.join("state files 学生");
        let image = root.join("helper files/fairplay-watchdog-development.exe");
        let lease = ApplicationLease::acquire(&state).unwrap();
        let child = VerifiedHelper::open(&image, pin(&image))
            .unwrap()
            .launch(&lease, 702)
            .unwrap();
        let ready = child.readiness().encode().unwrap();
        drop(child);
        std::fs::write(root.join("ready"), ready).unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        while !root.join("finish").exists() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(20));
        }
        return;
    }
    let fixture = Fixture::new();
    fixture.image();
    let state = fixture.state();
    let mut parent = ChildGuard(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "dropped_launcher_preserves_supervision_until_owned_parent_exits",
                "--nocapture",
            ])
            .env(CHILD, &fixture.0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while !fixture.0.join("ready").exists() {
        assert!(Instant::now() < deadline);
        assert!(parent.0.try_wait().unwrap().is_none());
        std::thread::sleep(Duration::from_millis(20));
    }
    let ready = Ready::decode(&std::fs::read(fixture.0.join("ready")).unwrap()).unwrap();
    let helper = ProcessWatch::open(ready.helper_pid).unwrap();
    assert_eq!(
        helper.identity().creation_filetime(),
        ready.helper_creation_filetime
    );
    std::thread::sleep(Duration::from_millis(300));
    assert!(!helper.has_exited().unwrap());
    assert!(!state.join("policy-journal.gate").exists());
    std::fs::write(fixture.0.join("finish"), b"finish").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while parent.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(helper.wait_for_exit(Duration::from_secs(5)).unwrap());
    assert_eq!(helper.exit_code().unwrap(), Some(10));
}

#[test]
fn pinned_executable_that_exits_without_readiness_is_not_accepted() {
    let fixture = Fixture::new();
    let image = fixture.0.join("owned-test-harness.exe");
    std::fs::copy(std::env::current_exe().unwrap(), &image).unwrap();
    let state = fixture.state();
    let lease = ApplicationLease::acquire(&state).unwrap();
    let helper = VerifiedHelper::open(&image, pin(&image)).unwrap();
    assert!(helper.launch(&lease, 703).is_err());
    assert!(!state.join("policy-journal.dat").exists());
}
