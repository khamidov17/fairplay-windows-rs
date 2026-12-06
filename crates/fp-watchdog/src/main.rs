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
                return Ok(
                    match monitor.recover_with_intent(&arguments.directory, |lease, intent| {
                        let restored = fp_lockdown::win::ports::restore_shell_and_machine(lease);
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .ok()
                            .and_then(|duration| i64::try_from(duration.as_millis()).ok());
                        report_failed = now.is_none_or(|now| {
                            match reporter.persist_crash(
                                lease,
                                intent == Some(fp_core::watchdog::RestartMode::Managed),
                                now,
                                delivery.reserved_until(now),
                            ) {
                                Ok(pending) => {
                                    pending_report = pending;
                                    false
                                }
                                Err(_) => true,
                            }
                        });
                        if restored {
                            Ok(())
                        } else {
                            Err(fp_core::recovery::RecoveryError::Unavailable)
                        }
                    }) {
                        Ok(report) if report.remaining == 0 => {
                            report_failed |= !delivery.finish_bounded();
                            if let Some((id, event)) = pending_report {
                                delivery.start(id, event);
                                report_failed |= !delivery.finish_bounded();
                            }
                            if monitor.restart_armed()
                                && parent_image
                                    .launch(monitor.native_restart(), exam_desktop)
                                    .is_err()
                            {
                                12
                            } else if report_failed {
                                13
                            } else {
                                10
                            }
                        }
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
