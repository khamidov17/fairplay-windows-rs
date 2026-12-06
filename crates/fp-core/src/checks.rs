use std::collections::{BTreeMap, BTreeSet};

pub const STUCK_HINT: &str = "\n\nStuck? Invigilator: Ctrl+Alt+E";
pub const RELEASE_MESSAGE: &str = "Your instructor can release this PC from DKU OJ. It unlocks by itself, usually within about 25 seconds. If you finished, use the hand-in on the exam page.";
pub const PENDING_SUMMARY: &str = "pending=1,blk=1";

#[derive(Debug, Clone)]
pub struct CheckFacts<'a> {
    pub vm: bool,
    pub vm_detail: &'a str,
    pub display_count: u32,
    pub mirrored: bool,
    pub on_console: bool,
    pub hook_healthy: bool,
    pub input_ok: bool,
    pub input_detail: &'a str,
    pub blocked_processes: &'a [String],
    pub pending_processes: &'a [String],
    pub input_desktop_ours: bool,
    pub separate_desktop: bool,
    pub separate_desktop_required: bool,
    pub elevated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckReport {
    pub key: String,
    pub event_type: &'static str,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckOutcome {
    pub problems: BTreeMap<&'static str, String>,
    pub summary: String,
    pub reports: Vec<CheckReport>,
}

impl CheckOutcome {
    pub fn can_close(&self) -> bool {
        self.problems.contains_key("proc")
    }

    pub fn blocking_text(&self) -> Option<String> {
        (!self.problems.is_empty()).then(|| {
            self.problems
                .values()
                .cloned()
                .collect::<Vec<_>>()
                .join("\n\n")
                + STUCK_HINT
        })
    }
}

pub fn evaluate(f: &CheckFacts<'_>) -> CheckOutcome {
    let mut problems = BTreeMap::new();
    let mut reports = Vec::new();
    let mut report = |key: &str, event_type, detail: &str| {
        reports.push(CheckReport {
            key: key.into(),
            event_type,
            detail: detail.into(),
        });
    };
    if f.vm {
        problems.insert(
            "vm",
            "FairPlay cannot be used in a virtual machine.\nUse the computer itself.".into(),
        );
        report("vm", "vm_detected", f.vm_detail);
    }
    if f.display_count > 1 || f.mirrored {
        problems.insert("display", "Only one screen is allowed.\nUnplug other displays and turn off duplicate/second-screen mode.".into());
        if f.mirrored {
            report(
                "mirror",
                "mirrored_display",
                &format!("displays={}", f.display_count),
            );
        } else {
            report(
                "display",
                "extra_display",
                &format!("count={}", f.display_count),
            );
        }
    }
    if !f.on_console {
        problems.insert(
            "remote",
            "This computer is being used remotely.\nThe exam only works at the computer itself."
                .into(),
        );
        report("remote", "remote_session", "not the console session");
    }
    if !f.hook_healthy {
        problems.insert(
            "tap",
            "The keyboard lock stopped working.\nAsk the invigilator.".into(),
        );
        report("tap", "tap_lost", "hook not healthy");
    }
    if !f.input_ok {
        report(
            &format!("input:{}", f.input_detail),
            "input_source_blocked",
            f.input_detail,
        );
    }
    if !f.blocked_processes.is_empty() {
        let names = f
            .blocked_processes
            .iter()
            .take(6)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        problems.insert("proc", format!("These apps must be closed for the exam:\n{names}\nFairPlay closes them in a few seconds, or press the button. Unsaved work in them is lost."));
    }
    if !f.input_desktop_ours {
        problems.insert(
            "desk",
            "The exam must stay on its own desktop.\nAsk the invigilator.".into(),
        );
        report("desk", "win_foreign_desktop", "input desktop not ours");
    }
    if !f.separate_desktop {
        let required = if f.separate_desktop_required {
            "yes"
        } else {
            "no"
        };
        report(
            "sep",
            "client_lock_fallback",
            &format!(
                "weak_lock: exam is not on its own desktop (separate desktop required: {required})"
            ),
        );
        if f.separate_desktop_required {
            problems.insert("sep", "This PC could not open the secure exam screen (separate exam desktop).\nAsk the invigilator.".into());
        }
    }
    let summary = format!(
        "vm={},disp={},mir={},console={},tap={},inp={},proc={},desk={},sep={},elev={},blk={}",
        u8::from(f.vm),
        f.display_count,
        u8::from(f.mirrored),
        u8::from(f.on_console),
        u8::from(f.hook_healthy),
        u8::from(f.input_ok),
        f.blocked_processes
            .len()
            .saturating_add(f.pending_processes.len()),
        u8::from(f.input_desktop_ours),
        u8::from(f.separate_desktop),
        u8::from(f.elevated),
        u8::from(!problems.is_empty())
    );
    CheckOutcome {
        problems,
        summary,
        reports,
    }
}

/// A politely asked app that is still alive after this long is force-closed (DKU only).
pub const POLITE_CLOSE_GRACE_MS: u64 = 3_000;
/// An app asked to close less than this long ago shows no blocking screen yet.
pub const OVERLAY_GRACE_MS: u64 = 2_000;
/// The grace belongs to the app, not to one pid: an app that relaunches itself must not start a
/// new grace every time. Kept for this long after the last sighting.
pub const RELAUNCH_WINDOW_MS: u64 = 10_000;

pub fn past_overlay_grace(first_seen_ms: u64, now_ms: u64) -> bool {
    now_ms
        .checked_sub(first_seen_ms)
        .is_some_and(|elapsed| elapsed >= OVERLAY_GRACE_MS)
}

pub fn grace_start(prior: Option<(u64, u64)>, now_ms: u64) -> u64 {
    prior
        .filter(|(first, last)| {
            first <= last
                && now_ms
                    .checked_sub(*last)
                    .is_some_and(|elapsed| elapsed < RELAUNCH_WINDOW_MS)
        })
        .map_or(now_ms, |(first, _)| first)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockingLook {
    Alert,
    Calm,
    Hidden,
}

impl BlockingLook {
    pub fn for_lock(native: bool, since_relock_ms: Option<u64>) -> Self {
        if !native {
            Self::Alert
        } else if since_relock_ms.is_some_and(|elapsed| elapsed < 10_000) {
            Self::Hidden
        } else {
            Self::Calm
        }
    }

    pub fn display_text(self, reason: &str) -> String {
        match self {
            Self::Alert => reason.into(),
            Self::Hidden => String::new(),
            Self::Calm => format!(
                "{}\n\n{RELEASE_MESSAGE}",
                reason
                    .split_once(STUCK_HINT)
                    .map_or(reason, |(text, _)| text)
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckCycle {
    generation: u64,
    sequence: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CycleResult {
    pub reports: Vec<CheckReport>,
    pub rerun: Option<CheckCycle>,
}

#[derive(Debug, Default)]
pub struct CheckMonitor {
    generation: Option<u64>,
    highest_generation: u64,
    sequence: u64,
    running: Option<CheckCycle>,
    again: bool,
    reported: BTreeSet<String>,
    outcome: Option<CheckOutcome>,
}

impl CheckMonitor {
    pub fn start(&mut self, generation: u64) -> bool {
        if generation <= self.highest_generation {
            return false;
        }
        self.generation = Some(generation);
        self.highest_generation = generation;
        self.running = None;
        self.again = false;
        self.reported.clear();
        self.outcome = None;
        true
    }

    pub fn stop(&mut self) {
        self.generation = None;
        self.running = None;
        self.again = false;
        self.outcome = None;
        self.reported.clear();
    }

    pub fn request(&mut self, rerun_if_busy: bool) -> Option<CheckCycle> {
        let generation = self.generation?;
        if self.running.is_some() {
            self.again |= rerun_if_busy;
            return None;
        }
        self.sequence = self.sequence.checked_add(1)?;
        let token = CheckCycle {
            generation,
            sequence: self.sequence,
        };
        self.running = Some(token);
        Some(token)
    }

    pub fn complete(
        &mut self,
        token: CheckCycle,
        outcome: Option<CheckOutcome>,
    ) -> Option<CycleResult> {
        if self.running != Some(token) || self.generation != Some(token.generation) {
            return None;
        }
        self.running = None;
        let reports = outcome.as_ref().map_or_else(Vec::new, |outcome| {
            outcome
                .reports
                .iter()
                .filter(|r| self.reported.insert(r.key.clone()))
                .cloned()
                .collect()
        });
        self.outcome = outcome;
        let rerun = if std::mem::take(&mut self.again) {
            self.request(false)
        } else {
            None
        };
        Some(CycleResult { reports, rerun })
    }

    pub fn summary(&self) -> Option<&str> {
        self.generation.map(|_| {
            self.outcome
                .as_ref()
                .map_or(PENDING_SUMMARY, |o| o.summary.as_str())
        })
    }

    pub fn outcome(&self) -> Option<&CheckOutcome> {
        self.outcome.as_ref()
    }
}

pub fn vm_vendor(values: &[String]) -> Option<&'static str> {
    const MARKERS: [&str; 15] = [
        "vmware",
        "virtualbox",
        "vbox",
        "qemu",
        "kvm",
        "parallels",
        "xen",
        "innotek",
        "bochs",
        "hyper-v",
        "msvm",
        "virtual machine",
        "red hat virtio",
        "google compute engine",
        "amazon ec2",
    ];
    let joined = values.join(" ").to_ascii_lowercase();
    MARKERS
        .iter()
        .copied()
        .find(|marker| joined.contains(marker))
}

pub fn vm_pci(value: &str) -> Option<&'static str> {
    const MARKERS: [&str; 6] = [
        "VEN_80EE", "VEN_15AD", "VEN_1AB8", "VEN_1AF4", "VEN_1B36", "VEN_5853",
    ];
    let upper = value.to_ascii_uppercase();
    MARKERS.into_iter().find(|marker| upper.contains(marker))
}

pub fn vm_mac(up: bool, loopback: bool, description: &str, mac: &[u8]) -> Option<&'static str> {
    if !up || loopback || mac.len() < 3 {
        return None;
    }
    let lower = description.to_ascii_lowercase();
    if lower.contains("vmnet") || lower.contains("host-only") {
        return None;
    }
    match mac[..3] {
        [0x08, 0x00, 0x27] => Some("080027"),
        [0x52, 0x54, 0x00] => Some("525400"),
        [0x00, 0x1c, 0x42] => Some("001C42"),
        [0x00, 0x0c, 0x29] => Some("000C29"),
        [0x00, 0x05, 0x69] => Some("000569"),
        _ => None,
    }
}

pub fn mirrored_sources(sources: &[(u32, i32, u32)]) -> bool {
    sources.iter().collect::<BTreeSet<_>>().len() < sources.len()
}
