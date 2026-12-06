//! The updater helper mode of the app exe. The shell calls [`run`] first thing in `main` with its arguments:
//!
//! * `--apply-update --wait-pid <pid>`: swap in the staged version, start it, wait for its health confirmation,
//!   roll back when it does not come ([`crate::apply::run_apply`]).
//! * `--rollback-update --wait-pid <pid>`: roll back an unconfirmed version ([`crate::apply::run_rollback`]).
//!
//! It returns `None` for any other command line (a normal start). The helper runs from `updater\`, a copy of the
//! app, because `current\` is renamed while it works.

use crate::apply::{Outcome, Services, run_apply, run_recovery, run_rollback};
use crate::error::Result;
use crate::fsutil::unix_now;
use crate::paths::Layout;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Apply { wait_pid: u32 },
    Rollback { wait_pid: u32 },
    Recover { wait_pid: u32 },
}

pub fn parse(args: &[String]) -> Option<Mode> {
    let mut apply = false;
    let mut rollback = false;
    let mut recover = false;
    let mut pid = 0u32;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--apply-update" => apply = true,
            "--rollback-update" => rollback = true,
            "--recover-update" => recover = true,
            "--wait-pid" => pid = iter.next()?.parse().ok()?,
            _ => {}
        }
    }
    match (apply, rollback, recover) {
        (true, false, false) => Some(Mode::Apply { wait_pid: pid }),
        (false, true, false) => Some(Mode::Rollback { wait_pid: pid }),
        (false, false, true) => Some(Mode::Recover { wait_pid: pid }),
        _ => None,
    }
}

/// Run the helper if `args` ask for it. `Some(result)` = this process was a helper and should exit now.
pub fn run(layout: &Layout, services: &Services<'_>, args: &[String]) -> Option<Result<Outcome>> {
    let mode = parse(args)?;
    let now = unix_now;
    Some(match mode {
        Mode::Apply { wait_pid } => run_apply(layout, services, wait_pid, &now),
        Mode::Rollback { wait_pid } => run_rollback(layout, services, wait_pid, &now),
        Mode::Recover { wait_pid } => run_recovery(layout, services, wait_pid, &now),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_modes() {
        assert_eq!(
            parse(&a(&["--apply-update", "--wait-pid", "42"])),
            Some(Mode::Apply { wait_pid: 42 })
        );
        assert_eq!(
            parse(&a(&["--rollback-update", "--wait-pid", "7"])),
            Some(Mode::Rollback { wait_pid: 7 })
        );
        assert_eq!(
            parse(&a(&["--apply-update"])),
            Some(Mode::Apply { wait_pid: 0 })
        );
    }

    #[test]
    fn recovery_is_exclusive_with_other_helper_modes() {
        assert_eq!(
            parse(&a(&["--recover-update", "--wait-pid", "42"])),
            Some(Mode::Recover { wait_pid: 42 })
        );
        assert_eq!(parse(&a(&["--recover-update", "--rollback-update"])), None);
        assert_eq!(parse(&a(&["--recover-update", "--apply-update"])), None);
    }

    #[test]
    fn anything_else_is_a_normal_start() {
        assert_eq!(parse(&a(&[])), None);
        assert_eq!(parse(&a(&["fairplay://x"])), None);
        assert_eq!(parse(&a(&["--apply-update", "--rollback-update"])), None);
        assert_eq!(parse(&a(&["--apply-update", "--wait-pid", "nope"])), None);
        assert_eq!(parse(&a(&["--apply-update", "--wait-pid"])), None);
    }
}
