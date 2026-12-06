use fp_core::recovery::Owner;
use fp_core::watchdog::{NativeWatch, ParentState, READY_BYTES, RELEASE_BYTE, Ready, Step};

#[test]
fn parent_death_requires_restart_even_after_pipe_loss() {
    let mut watch = NativeWatch::default();
    assert_eq!(watch.step(ParentState::Alive), Step::Watch);
    assert_eq!(
        watch.step(ParentState::Dead),
        Step::RestoreAndRequireRestart
    );
    assert_eq!(watch.step(ParentState::Unknown), Step::RefuseUnknownParent);
    watch.receive(&[0, 1, 0x51, 0x53, 255]);
    watch.close_channel();
    assert_eq!(watch.step(ParentState::Alive), Step::WatchWithoutChannel);
    assert_eq!(
        watch.step(ParentState::Dead),
        Step::RestoreAndRequireRestart
    );
    watch.receive(&[RELEASE_BYTE]);
    assert_eq!(
        watch.step(ParentState::Dead),
        Step::RestoreAndRequireRestart
    );
}

#[test]
fn only_received_release_byte_latches_clean_exit_and_wins_death_race() {
    let mut watch = NativeWatch::default();
    watch.receive(&[0, RELEASE_BYTE, 255]);
    watch.close_channel();
    for state in [ParentState::Alive, ParentState::Dead, ParentState::Unknown] {
        assert_eq!(watch.step(state), Step::Released);
    }
}

fn frame() -> Ready {
    Ready {
        owner: Owner {
            pid: 123,
            creation_filetime: 456,
            generation: 789,
        },
        helper_pid: 234,
        helper_creation_filetime: 567,
    }
}

#[test]
fn readiness_is_exactly_bound_to_both_process_lifetimes_and_generation() {
    let ready = frame();
    let bytes = ready.encode().unwrap();
    assert_eq!(Ready::decode(&bytes), Some(ready));
    assert!(ready.matches(ready.owner, 234, 567));
    for owner in [
        Owner {
            pid: 124,
            ..ready.owner
        },
        Owner {
            creation_filetime: 457,
            ..ready.owner
        },
        Owner {
            generation: 790,
            ..ready.owner
        },
    ] {
        assert!(!ready.matches(owner, 234, 567));
    }
    assert!(!ready.matches(ready.owner, 235, 567));
    assert!(!ready.matches(ready.owner, 234, 568));
    for length in 0..READY_BYTES {
        assert_eq!(Ready::decode(&bytes[..length]), None);
    }
    let mut extra = bytes.to_vec();
    extra.push(0);
    assert_eq!(Ready::decode(&extra), None);
    for index in 0..8 {
        let mut corrupted = bytes;
        corrupted[index] ^= 1;
        assert_eq!(Ready::decode(&corrupted), None);
    }
}

#[test]
fn invalid_readiness_cannot_be_encoded_or_decoded() {
    let valid = frame().encode().unwrap();
    for range in [8..12, 12..20, 20..28, 28..32, 32..40] {
        let mut bytes = valid;
        bytes[range].fill(0);
        assert_eq!(Ready::decode(&bytes), None);
    }
    let mut same_process = frame();
    same_process.helper_pid = same_process.owner.pid;
    assert_eq!(same_process.encode(), None);
}
