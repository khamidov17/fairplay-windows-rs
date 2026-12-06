#![cfg(windows)]

use fp_core::recovery::Owner;
use fp_core::watchdog::{READY_BYTES, RELEASE_BYTE, Ready};
use fp_windows::runtime::ProcessWatch;
use rand_core::{OsRng, RngCore};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let directory = std::env::temp_dir().join(format!(
            "fairplay-watchdog-process-{}-{}",
            std::process::id(),
            OsRng.next_u64()
        ));
        std::fs::create_dir(&directory).unwrap();
        Self(directory)
    }

    fn spawn(&self, owner: Owner) -> ChildGuard {
        ChildGuard(
            Command::new(env!("CARGO_BIN_EXE_fairplay-watchdog-development"))
                .arg("--monitor-policy-recovery")
                .arg(owner.pid.to_string())
                .arg(owner.creation_filetime.to_string())
                .arg(owner.generation.to_string())
                .arg(&self.0)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        )
    }

    fn no_recovery_records(&self, reporter_attached: bool) {
        let mut entries = std::fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        entries.sort();
        let expected = if reporter_attached {
            vec![std::ffi::OsString::from("event-outbox.gate")]
        } else {
            Vec::new()
        };
        assert_eq!(entries, expected);
        if reporter_attached {
            let gate = std::fs::symlink_metadata(self.0.join("event-outbox.gate")).unwrap();
            assert!(gate.is_file());
            assert_eq!(gate.len(), 0);
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct ChildGuard(Child);

impl ChildGuard {
    fn readiness(&mut self, owner: Owner) {
        let identity = ProcessWatch::open(self.0.id()).unwrap().identity();
        let mut output = self.0.stdout.take().unwrap();
        let (send, receive) = mpsc::sync_channel(1);
        let reader = std::thread::spawn(move || {
            let mut bytes = [0; READY_BYTES];
            let result = output.read_exact(&mut bytes).map(|()| bytes);
            let _ = send.send(result);
        });
        let bytes = receive
            .recv_timeout(Duration::from_secs(10))
            .expect("watchdog readiness timed out")
            .unwrap();
        reader.join().unwrap();
        assert!(Ready::decode(&bytes).unwrap().matches(
            owner,
            identity.pid(),
            identity.creation_filetime()
        ));
    }

    fn exit(&mut self) -> i32 {
        let start = Instant::now();
        loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                return status.code().unwrap();
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "watchdog exit timed out"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn owner() -> Owner {
    let identity = ProcessWatch::current().unwrap().identity();
    Owner {
        pid: identity.pid(),
        creation_filetime: identity.creation_filetime(),
        generation: 19,
    }
}

#[test]
fn actual_helper_acknowledges_both_process_lifetimes_and_release_exits_without_recovery_records() {
    let fixture = Fixture::new();
    let owner = owner();
    let mut child = fixture.spawn(owner);
    child.readiness(owner);
    child
        .0
        .stdin
        .as_mut()
        .unwrap()
        .write_all(&[RELEASE_BYTE])
        .unwrap();
    child.0.stdin.take();
    assert_eq!(child.exit(), 0);
    fixture.no_recovery_records(true);
}

#[test]
fn channel_closure_without_release_does_not_restore_or_exit_while_parent_lives() {
    let fixture = Fixture::new();
    let owner = owner();
    let mut child = fixture.spawn(owner);
    child.readiness(owner);
    child
        .0
        .stdin
        .as_mut()
        .unwrap()
        .write_all(&[0x51, 0x53])
        .unwrap();
    child.0.stdin.take();
    std::thread::sleep(Duration::from_millis(400));
    assert!(child.0.try_wait().unwrap().is_none());
    fixture.no_recovery_records(true);
}

#[test]
fn substituted_parent_creation_time_is_rejected_before_readiness_or_recovery() {
    let fixture = Fixture::new();
    let owner = owner();
    let mut child = fixture.spawn(Owner {
        creation_filetime: owner.creation_filetime + 1,
        ..owner
    });
    assert_eq!(child.exit(), 4);
    let mut bytes = Vec::new();
    child
        .0
        .stdout
        .take()
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    assert!(bytes.is_empty());
    fixture.no_recovery_records(false);
}
