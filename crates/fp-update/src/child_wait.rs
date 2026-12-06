use std::io;
use std::time::Duration;

pub(crate) trait ChildProcess {
    fn exited(&mut self) -> io::Result<bool>;
    fn terminate(&mut self) -> io::Result<()>;
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Completed,
    Terminated,
    Unconfirmed,
}

pub(crate) fn wait(
    child: &mut impl ChildProcess,
    timeout: Duration,
    mut elapsed: impl FnMut() -> Duration,
    mut sleep: impl FnMut(Duration),
) -> Outcome {
    loop {
        match child.exited() {
            Ok(true) => return Outcome::Completed,
            Ok(false) if elapsed() < timeout => sleep(Duration::from_millis(500)),
            _ => break,
        }
    }
    let _ = child.terminate();
    let deadline = elapsed().saturating_add(Duration::from_secs(5));
    loop {
        match child.exited() {
            Ok(true) => return Outcome::Terminated,
            Ok(false) if elapsed() < deadline => sleep(Duration::from_millis(100)),
            _ => return Outcome::Unconfirmed,
        }
    }
}

#[cfg(windows)]
impl ChildProcess for std::process::Child {
    fn exited(&mut self) -> io::Result<bool> {
        self.try_wait().map(|status| status.is_some())
    }

    fn terminate(&mut self) -> io::Result<()> {
        self.kill()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::collections::VecDeque;

    struct Child {
        polls: VecDeque<io::Result<bool>>,
        terminate_ok: bool,
        terminations: usize,
    }

    impl ChildProcess for Child {
        fn exited(&mut self) -> io::Result<bool> {
            self.polls.pop_front().unwrap_or(Ok(false))
        }

        fn terminate(&mut self) -> io::Result<()> {
            self.terminations += 1;
            if self.terminate_ok {
                Ok(())
            } else {
                Err(io::Error::other("kill failed"))
            }
        }
    }

    fn run(child: &mut Child) -> (Outcome, Duration) {
        let clock = Cell::new(Duration::ZERO);
        let result = wait(
            child,
            Duration::from_secs(1),
            || clock.get(),
            |delay| {
                clock.set(clock.get() + delay);
            },
        );
        (result, clock.get())
    }

    #[test]
    fn natural_exit_needs_no_termination() {
        let mut child = Child {
            polls: [Ok(false), Ok(true)].into(),
            terminate_ok: true,
            terminations: 0,
        };
        assert_eq!(
            run(&mut child),
            (Outcome::Completed, Duration::from_millis(500))
        );
        assert_eq!(child.terminations, 0);
    }

    #[test]
    fn query_failure_still_attempts_termination_and_reaps() {
        let mut child = Child {
            polls: [Err(io::Error::other("query failed")), Ok(false), Ok(true)].into(),
            terminate_ok: true,
            terminations: 0,
        };
        assert_eq!(
            run(&mut child),
            (Outcome::Terminated, Duration::from_millis(100))
        );
        assert_eq!(child.terminations, 1);
    }

    #[test]
    fn failed_or_ineffective_termination_is_bounded() {
        for terminate_ok in [false, true] {
            let mut child = Child {
                polls: VecDeque::new(),
                terminate_ok,
                terminations: 0,
            };
            assert_eq!(
                run(&mut child),
                (Outcome::Unconfirmed, Duration::from_secs(6))
            );
            assert_eq!(child.terminations, 1);
        }
    }

    #[test]
    fn failed_post_termination_query_never_reports_reaped() {
        let mut child = Child {
            polls: [
                Err(io::Error::other("query failed")),
                Err(io::Error::other("still failed")),
            ]
            .into(),
            terminate_ok: false,
            terminations: 0,
        };
        assert_eq!(run(&mut child).0, Outcome::Unconfirmed);
        assert_eq!(child.terminations, 1);
    }
}
