#[cfg(windows)]
mod delivery;

use fp_core::recovery::Owner;
use std::ffi::OsString;
use std::path::PathBuf;

struct Arguments {
    owner: Owner,
    directory: PathBuf,
}

fn parse(args: impl IntoIterator<Item = OsString>) -> Option<Arguments> {
    let mut args = args.into_iter();
    if args.next()?.to_str()? != "--monitor-policy-recovery" {
        return None;
    }
    let pid = args.next()?.to_str()?.parse().ok()?;
    let creation_filetime = args.next()?.to_str()?.parse().ok()?;
    let generation = args.next()?.to_str()?.parse().ok()?;
    let directory = PathBuf::from(args.next()?);
    if args.next().is_some()
        || pid == 0
        || creation_filetime == 0
        || generation == 0
        || !directory.is_absolute()
    {
        return None;
    }
    Some(Arguments {
        owner: Owner {
            pid,
            creation_filetime,
            generation,
        },
        directory,
    })
}

fn main() -> std::process::ExitCode {
    let Some(arguments) = parse(std::env::args_os().skip(1)) else {
        eprintln!(
            "expected development watchdog owner identity, generation and absolute state directory"
        );
        return std::process::ExitCode::from(2);
    };
    std::process::ExitCode::from(run(arguments))
}

#[cfg(any(windows, test))]
fn finish_recovery(
    relaunch: impl FnOnce() -> std::io::Result<()>,
    deliver: impl FnOnce(bool) -> bool,
    report_failed: bool,
) -> u8 {
    let launched = relaunch().is_ok();
    let delivered = deliver(launched);
    if !launched {
        12
    } else if report_failed || !delivered {
        13
    } else {
        10
    }
}

/// How long the relaunched app has to confirm that it holds the lock before physical recovery runs.
#[cfg(any(windows, test))]
const RELOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(20);

#[cfg(any(windows, test))]
fn relock_wait() -> std::time::Duration {
    #[cfg(debug_assertions)]
    if let Some(millis) = std::env::var("FAIRPLAY_RELOCK_WAIT_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
    {
        return std::time::Duration::from_millis(millis);
    }
    RELOCK_WAIT
}

/// The exit code after a lock-first recovery: 14 when the relaunched app confirmed it holds the lock and
/// no physical recovery ran (13 when its crash report or delivery failed). Unconfirmed is never decided
/// here: that path runs the ordinary recovery and its own codes.
#[cfg(any(windows, test))]
fn lock_first_exit(report_failed: bool, delivered: bool) -> u8 {
    if report_failed || !delivered { 13 } else { 14 }
}

/// Lock-first recovery waits for the relaunched app to confirm its lock, so it applies only where that app can
/// lock by itself at start: the native app. A managed app comes back unlocked and can never confirm.
#[cfg(any(windows, test))]
fn lock_first(native_restart: bool) -> bool {
    native_restart
}

#[cfg(any(windows, test))]
fn direct_crash_delivery(restart_requested: bool, launch_succeeded: bool) -> bool {
    !restart_requested || !launch_succeeded
}

#[cfg(not(windows))]
fn run(arguments: Arguments) -> u8 {
    let _ = (arguments.owner, arguments.directory);
    eprintln!("development watchdog requires Windows");
    3
}

#[cfg(windows)]
fn run(arguments: Arguments) -> u8 {
    match run_windows(arguments) {
        Ok(code) => code,
        Err(_) => {
            eprintln!("development watchdog operation failed; recovery is not confirmed");
            4
        }
    }
}

#[cfg(windows)]
fn run_windows(arguments: Arguments) -> std::io::Result<u8> {
    use fp_core::watchdog::Step;
    use fp_windows::watchdog::{ParentMonitor, ReleasePipe};
    use std::io::Write;
    use std::os::windows::io::{AsHandle, AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType};

    if !arguments.directory.is_dir() {
        return Err(std::io::Error::other(
            "watchdog state directory is unavailable",
        ));
    }
    let input = std::io::stdin().as_handle().try_clone_to_owned()?;
    let mut output = std::io::stdout().lock();
    if unsafe { GetFileType(output.as_raw_handle()) } != FILE_TYPE_PIPE {
        return Err(std::io::Error::other("watchdog output is not a pipe"));
    }
    let mut monitor = ParentMonitor::attach(arguments.owner, ReleasePipe::new(input)?)?;
    let parent_image = monitor.verified_parent_image()?;
    let exam_desktop = fp_lockdown::win::exam_desktop::is_current_process_on_exam_desktop();
    let mut reporter = fp_windows::watchdog_report::ManagedCrashReporter::attach(
        arguments.owner,
        arguments.directory.clone(),
    )?;
    let mut delivery = delivery::Delivery::new(arguments.directory.clone());
    let mut next_observation = std::time::Instant::now();
    let ready = monitor
        .readiness()?
        .encode()
        .ok_or_else(|| std::io::Error::other("invalid readiness"))?;
    output.write_all(&ready)?;
    output.flush()?;
    loop {
        let step = monitor.poll()?;
        let _ = delivery.poll();
        if matches!(step, Step::Watch | Step::WatchWithoutChannel)
            && std::time::Instant::now() >= next_observation
        {
            let captured = reporter.observe(monitor.managed_restart()).unwrap_or(false);
            if matches!(monitor.poll()?, Step::Watch | Step::WatchWithoutChannel)
                && let Ok(now) = fp_windows::watchdog_report::current_millis()
                && let Ok(Some((id, event))) = reporter
                    .persist_missing(monitor.managed_restart(), delivery.reserved_until(now))
            {
                delivery.start(id, event);
            }
            next_observation = std::time::Instant::now()
                + std::time::Duration::from_millis(if captured { 1000 } else { 100 });
        }
        match step {
            Step::Watch | Step::WatchWithoutChannel => {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Step::Released => return Ok(0),
            Step::RefuseUnknownParent => return Ok(4),
            Step::RestoreAndRequireRestart => {
                let mut report_failed = false;
                let mut pending_report = None;
                let mut report_done = false;
                // Lock first: with the native restart armed, the app comes back to a locked screen BEFORE
                // anything is restored. Only its confirmation lets physical recovery be skipped.
                // Only the native app can lock on its own at start (`--relock`). A managed (Connect) app comes
                // back unlocked and takes its lock again only when the student re-enters the exam through the
                // server, so it can never confirm: waiting for it cost every managed crash a 20 s wait and then
                // the end of the app that had just come back (seen in the end-to-end exam, run 48838077286).
                // Managed keeps the ordinary path: restore first, then relaunch.
                if lock_first(monitor.native_restart()) {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .ok()
                        .and_then(|duration| i64::try_from(duration.as_millis()).ok());
                    if let Ok(outcome) =
                        monitor.with_recovery_lease(&arguments.directory, |lease, intent| {
                            now.map(|now| {
                                reporter.persist_crash(
                                    lease,
                                    intent == Some(fp_core::watchdog::RestartMode::Managed),
                                    now,
                                    0,
                                )
                            })
                        })
                    {
                        report_done = true;
                        match outcome {
                            Some(Ok(pending)) => pending_report = pending,
                            _ => report_failed = true,
                        }
                    }
                    // the lease is released again: the new app must be able to take it
                    let native = monitor.native_restart();
                    let confirmed = fp_windows::relock_confirm::Confirmation::create()
                        .ok()
                        .and_then(|confirmation| {
                            let mut child = parent_image
                                .launch_confirmed(native, exam_desktop, confirmation.token())
                                .ok()?;
                            let confirmed = confirmation
                                .wait(relock_wait(), || child.try_wait().ok().flatten().is_none());
                            if !confirmed {
                                // never leave an app that did not lock running beside the recovery
                                let _ = child.kill();
                                let _ = child.wait();
                            }
                            Some(confirmed)
                        })
                        .unwrap_or(false);
                    if confirmed {
                        let delivered = delivery.finish_bounded();
                        return Ok(lock_first_exit(report_failed, delivered));
                    }
                    // unconfirmed: restore the PC as before, relaunch once more, and report
                }
                return Ok(
                    match monitor.recover_with_intent(&arguments.directory, |lease, intent| {
                        let restored = fp_lockdown::win::ports::restore_shell_and_machine(lease);
                        if !report_done {
                            let now = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .ok()
                                .and_then(|duration| i64::try_from(duration.as_millis()).ok());
                            report_failed = now.is_none_or(|now| {
                                match reporter.persist_crash(
                                    lease,
                                    intent == Some(fp_core::watchdog::RestartMode::Managed),
                                    now,
                                    if intent.is_some() {
                                        0
                                    } else {
                                        delivery.reserved_until(now)
                                    },
                                ) {
                                    Ok(pending) => {
                                        pending_report = pending;
                                        false
                                    }
                                    Err(_) => true,
                                }
                            });
                        }
                        if restored {
                            Ok(())
                        } else {
                            Err(fp_core::recovery::RecoveryError::Unavailable)
                        }
                    }) {
                        Ok(report) if report.remaining == 0 => finish_recovery(
                            || {
                                if monitor.restart_armed() {
                                    parent_image.launch(monitor.native_restart(), exam_desktop)
                                } else {
                                    Ok(())
                                }
                            },
                            |launched| {
                                let mut delivered = delivery.finish_bounded();
                                if direct_crash_delivery(monitor.restart_armed(), launched)
                                    && let Some((id, event)) = pending_report
                                {
                                    delivery.start(id, event);
                                    delivered &= delivery.finish_bounded();
                                }
                                delivered
                            },
                            report_failed,
                        ),
                        _ => 11,
                    },
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    #[test]
    fn recovery_relaunch_precedes_report_wait_and_delivery_errors_cannot_skip_it() {
        use std::cell::Cell;
        for report_failed in [false, true] {
            for delivered in [false, true] {
                let launched = Cell::new(false);
                let code = finish_recovery(
                    || {
                        launched.set(true);
                        Ok(())
                    },
                    |success| {
                        assert!(success);
                        assert!(launched.get(), "report delivery must not delay relaunch");
                        delivered
                    },
                    report_failed,
                );
                assert!(launched.get());
                assert_eq!(code, if report_failed || !delivered { 13 } else { 10 });
            }
        }
    }

    #[test]
    fn only_the_native_app_is_waited_for_because_a_managed_app_comes_back_unlocked() {
        assert!(lock_first(true));
        assert!(!lock_first(false));
    }

    #[test]
    fn a_confirmed_lock_skips_recovery_and_has_its_own_exit_codes() {
        assert_eq!(lock_first_exit(false, true), 14);
        assert_eq!(lock_first_exit(true, true), 13);
        assert_eq!(lock_first_exit(false, false), 13);
        // the confirmation window is bounded: a PC is never left locked waiting for an app
        assert!(RELOCK_WAIT >= std::time::Duration::from_secs(5));
        assert!(RELOCK_WAIT <= std::time::Duration::from_secs(60));
        // none of the lock-first codes collides with the existing recovery codes
        for code in [0u8, 4, 10, 11, 12, 13] {
            assert_ne!(lock_first_exit(false, true), code);
        }
    }

    #[test]
    fn restarted_app_owns_crash_report_but_absent_app_keeps_direct_fallback() {
        for (restart_requested, launch_succeeded, expected) in [
            (true, true, false),
            (true, false, true),
            (false, true, true),
            (false, false, true),
        ] {
            let direct = std::cell::Cell::new(false);
            let code = finish_recovery(
                || {
                    if launch_succeeded {
                        Ok(())
                    } else {
                        Err(std::io::Error::other("launch failed"))
                    }
                },
                |success| {
                    direct.set(direct_crash_delivery(restart_requested, success));
                    true
                },
                false,
            );
            assert_eq!(direct.get(), expected);
            assert_eq!(code, if launch_succeeded { 10 } else { 12 });
        }
    }

    #[test]
    fn failed_relaunch_still_attempts_durable_report_delivery() {
        use std::cell::Cell;
        for delivered in [false, true] {
            let attempted = Cell::new(false);
            assert_eq!(
                finish_recovery(
                    || Err(std::io::Error::other("launch refused")),
                    |success| {
                        assert!(!success);
                        attempted.set(true);
                        delivered
                    },
                    false,
                ),
                12,
            );
            assert!(attempted.get());
        }
    }

    #[test]
    fn parser_requires_exact_mode_positive_identity_and_absolute_directory() {
        let root = if cfg!(windows) {
            "C:\\FairPlayTest"
        } else {
            "/FairPlayTest"
        };
        let valid = args(&["--monitor-policy-recovery", "1", "2", "3", root]);
        assert!(parse(valid.clone()).is_some());
        for index in 0..valid.len() {
            let mut invalid = valid.clone();
            invalid.remove(index);
            assert!(parse(invalid).is_none());
        }
        for index in 1..=3 {
            for value in ["0", "-1", "bad", "18446744073709551616"] {
                let mut invalid = valid.clone();
                invalid[index] = value.into();
                assert!(parse(invalid).is_none());
            }
        }
        let mut invalid = valid.clone();
        invalid[4] = "relative".into();
        assert!(parse(invalid).is_none());
        let mut invalid = valid;
        invalid.push("--relock".into());
        assert!(parse(invalid).is_none());
    }
}
