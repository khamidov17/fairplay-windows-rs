pub const POLL_INTERVAL_MS: u64 = 300;
pub const REPORT_INTERVAL_MS: u64 = 5_000;
pub const OTHER_FOREGROUND_EVENT: &str = "other_app_foreground";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Observation {
    ExamWindow,
    OwnProcess,
    TrustedVpn,
    NoWindow,
    OtherProcess(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    LeaveAlone,
    Reclaim { report_pid: Option<u32> },
}

#[derive(Default)]
pub struct ForegroundPolicy {
    last_pid: Option<u32>,
    last_report_ms: u64,
}

impl ForegroundPolicy {
    pub fn observe(&mut self, observation: Observation, now_ms: u64) -> Decision {
        match observation {
            Observation::ExamWindow | Observation::OwnProcess | Observation::TrustedVpn => {
                Decision::LeaveAlone
            }
            Observation::NoWindow => Decision::Reclaim { report_pid: None },
            Observation::OtherProcess(pid) => {
                let report = pid != 0
                    && (self.last_pid != Some(pid)
                        || now_ms
                            .checked_sub(self.last_report_ms)
                            .is_some_and(|elapsed| elapsed > REPORT_INTERVAL_MS));
                if report {
                    self.last_pid = Some(pid);
                    self.last_report_ms = now_ms;
                }
                Decision::Reclaim {
                    report_pid: report.then_some(pid),
                }
            }
        }
    }
}

pub fn reclaim_failed(original_window: usize, current_window: usize, reclaimed: bool) -> bool {
    !reclaimed && original_window != 0 && original_window == current_window
}
