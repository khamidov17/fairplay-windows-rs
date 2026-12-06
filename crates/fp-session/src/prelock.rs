//! Pre-exam lock (PreLock.cs): the lock a student starts before an attempt is attached, and what the
//! watchdog does with a leftover marker. Pure decisions; the shell performs the effects.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    LockNow,
    AlreadyPreLocked,
    AlreadyExamLocked,
}

/// A stale `pre_locked` flag while unlocked never counts: the answer is `LockNow`.
pub fn on_pre_lock(locked: bool, pre_locked: bool) -> Request {
    if !locked {
        Request::LockNow
    } else if pre_locked {
        Request::AlreadyPreLocked
    } else {
        Request::AlreadyExamLocked
    }
}

/// Only a pure pre-lock may be released by the page: never the exam lock, never with an attempt
/// attached, never in a website exam.
pub fn may_pre_unlock(locked: bool, pre_locked: bool, exam_bound: bool, external: bool) -> bool {
    locked && pre_locked && !exam_bound && !external
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreUnlockReply {
    Unlock,
    NotLocked,
    Refuse,
}

pub fn on_pre_unlock(
    locked: bool,
    pre_locked: bool,
    exam_bound: bool,
    external: bool,
) -> PreUnlockReply {
    if !locked {
        PreUnlockReply::NotLocked
    } else if may_pre_unlock(locked, pre_locked, exam_bound, external) {
        PreUnlockReply::Unlock
    } else {
        PreUnlockReply::Refuse
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Leftover {
    None,
    ExamLock,
    PreLock,
    JournalOnly,
}

/// What a previous run left behind: the exam marker wins over the pre-lock marker.
pub fn classify(lock_marker: bool, pre_lock_marker: bool, pending_journal: bool) -> Leftover {
    if lock_marker {
        Leftover::ExamLock
    } else if pre_lock_marker {
        Leftover::PreLock
    } else if pending_journal {
        Leftover::JournalOnly
    } else {
        Leftover::None
    }
}

/// A crash before the exam started is not reported as a kill.
pub fn reports_killed(leftover: Leftover) -> bool {
    matches!(leftover, Leftover::ExamLock | Leftover::JournalOnly)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchdogStep {
    Watch,
    ExitQuietly,
    CleanUnlock,
    RestoreOnly,
    ReportKill,
    MarkerRemoved,
}

pub fn on_watchdog_round(
    started_for_pre_lock: bool,
    parent_alive: bool,
    marker_exists: bool,
    exam_marker_seen: bool,
    clean_unlock: bool,
) -> WatchdogStep {
    if started_for_pre_lock {
        if clean_unlock || exam_marker_seen || marker_exists {
            return WatchdogStep::ExitQuietly;
        }
        return if parent_alive {
            WatchdogStep::Watch
        } else {
            WatchdogStep::RestoreOnly
        };
    }
    if clean_unlock {
        return WatchdogStep::CleanUnlock;
    }
    if !parent_alive {
        return WatchdogStep::ReportKill;
    }
    if marker_exists {
        WatchdogStep::Watch
    } else {
        WatchdogStep::MarkerRemoved
    }
}
