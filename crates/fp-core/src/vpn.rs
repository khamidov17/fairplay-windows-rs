pub const REQUIRED_SIGNER: &str = "Cisco Systems, Inc.";
pub const FRONT_GRACE_MS: u64 = 300_000;
pub const TOTAL_CAP_MS: u64 = 900_000;

pub fn client_paths(program_files_x86: &str) -> [String; 2] {
    let root = program_files_x86.trim_end_matches(['\\', '/']);
    [
        format!(r"{root}\Cisco\Cisco Secure Client\UI\csc_ui.exe"),
        format!(r"{root}\Cisco\Cisco AnyConnect Secure Mobility Client\vpnui.exe"),
    ]
}

pub fn signer_accepted(signature_valid: bool, signer: Option<&str>) -> bool {
    signature_valid && signer == Some(REQUIRED_SIGNER)
}

pub fn approved_path(image: &str, program_files_x86: &str) -> bool {
    let normalized = image.trim().replace('/', "\\");
    !normalized.contains("\\..\\")
        && !normalized.ends_with("\\..")
        && client_paths(program_files_x86)
            .iter()
            .any(|candidate| normalized.eq_ignore_ascii_case(candidate))
}

pub fn is_cisco_image_name(image: &str) -> bool {
    let leaf = image.rsplit(['/', '\\']).next().unwrap_or(image);
    let name = leaf
        .rsplit_once('.')
        .map_or(leaf, |(stem, _)| stem)
        .to_ascii_lowercase();
    matches!(
        name.as_str(),
        "csc_ui"
            | "vpnui"
            | "vpndownloader"
            | "vpnagent"
            | "acuninstallhost"
            | "uninstall"
            | "dart"
            | "acwebhelper"
            | "acsocktun"
            | "aciseagent"
    ) || name.starts_with("cisco")
        || name.starts_with("anyconnect")
        || name.starts_with("csc_")
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WindowBudget {
    used_ms: u64,
    opened: Option<(u64, u64)>,
}

impl WindowBudget {
    pub fn new(committed_ms: u64) -> Self {
        Self {
            used_ms: committed_ms.min(TOTAL_CAP_MS),
            opened: None,
        }
    }
    pub fn used_ms(&self) -> u64 {
        self.used_ms
    }
    pub fn committed_ms(&self) -> u64 {
        self.used_ms + self.opened.map_or(0, |(start, end)| end - start)
    }
    pub fn request(&mut self, now_ms: u64) -> Option<u64> {
        if self.opened.is_some_and(|(_, end)| end <= now_ms) {
            self.close(now_ms);
        }
        if self.opened.is_some() {
            return None;
        }
        let allowed = FRONT_GRACE_MS.min(TOTAL_CAP_MS - self.used_ms);
        if allowed == 0 {
            return None;
        }
        let until = now_ms.checked_add(allowed)?;
        self.opened = Some((now_ms, until));
        Some(until)
    }
    /// Whether a new window could be opened now (none open, total cap not spent).
    pub fn can_open(&self, now_ms: u64) -> bool {
        if self.opened.is_some_and(|(_, end)| end > now_ms) {
            return false;
        }
        TOTAL_CAP_MS > self.used_ms
    }
    pub fn is_open(&mut self, now_ms: u64) -> bool {
        if self.opened.is_some_and(|(_, end)| end <= now_ms) {
            self.close(now_ms);
        }
        self.opened.is_some()
    }
    pub fn close(&mut self, now_ms: u64) {
        if let Some((start, end)) = self.opened.take() {
            self.used_ms += now_ms.min(end).saturating_sub(start);
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LoadRetry {
    failures: usize,
    prompted: bool,
}
impl LoadRetry {
    /// Failures in a row after which the VPN prompt is offered once.
    pub const PROMPT_AFTER: usize = 2;
    pub fn failures(&self) -> usize {
        self.failures
    }
    pub fn prompted(&self) -> bool {
        self.prompted
    }
    pub fn failed(&mut self) -> u64 {
        self.failures = self.failures.saturating_add(1);
        [2, 4, 8, 15, 30][self.failures.saturating_sub(1).min(4)]
    }
    pub fn clear(&mut self) {
        self.failures = 0;
    }
    pub fn should_prompt(
        &mut self,
        installed: bool,
        connected: bool,
        host_answered_recently: bool,
    ) -> bool {
        if !installed
            || connected
            || host_answered_recently
            || self.prompted
            || self.failures < Self::PROMPT_AFTER
        {
            return false;
        }
        self.prompted = true;
        true
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NetworkEdge(Option<bool>);
impl NetworkEdge {
    pub fn update(&mut self, available: bool) -> bool {
        let changed = self.0 != Some(available);
        self.0 = Some(available);
        available && changed
    }
}
