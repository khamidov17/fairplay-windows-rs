use std::time::{Duration, Instant};

pub const MAX_ADAPTERS: usize = 256;
pub const MAX_ADDRESSES_PER_ADAPTER: usize = 64;
pub const MAX_ADAPTER_NAME_BYTES: usize = 512;
pub const MAX_ADDRESS_BYTES: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adapter {
    pub name: String,
    pub up: bool,
    pub addresses: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkSnapshot(Vec<(String, Vec<String>)>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidSnapshot;

impl NetworkSnapshot {
    pub fn available(&self) -> bool {
        self.0
            .iter()
            .flat_map(|(_, addresses)| addresses)
            .any(|address| {
                address
                    .split('%')
                    .next()
                    .and_then(|address| address.parse::<std::net::IpAddr>().ok())
                    .is_some_and(|address| !address.is_loopback() && !address.is_unspecified())
            })
    }

    pub fn from_adapters(adapters: &[Adapter]) -> Result<Self, InvalidSnapshot> {
        if adapters.len() > MAX_ADAPTERS {
            return Err(InvalidSnapshot);
        }
        let mut active = Vec::new();
        for adapter in adapters {
            if adapter.name.len() > MAX_ADAPTER_NAME_BYTES
                || adapter.addresses.len() > MAX_ADDRESSES_PER_ADAPTER
                || adapter
                    .addresses
                    .iter()
                    .any(|address| address.len() > MAX_ADDRESS_BYTES)
            {
                return Err(InvalidSnapshot);
            }
            if adapter.up && !adapter.addresses.is_empty() {
                let mut addresses = adapter.addresses.clone();
                addresses.sort();
                active.push((adapter.name.clone(), addresses));
            }
        }
        active.sort();
        Ok(Self(active))
    }
}

#[derive(Clone, Debug)]
pub struct NetworkChangeDebounce {
    quiet: Duration,
    stable: Option<NetworkSnapshot>,
    pending: Option<(NetworkSnapshot, Instant)>,
    latest_note: Option<Instant>,
}

impl Default for NetworkChangeDebounce {
    fn default() -> Self {
        Self::new(Duration::from_secs(2))
    }
}

impl NetworkChangeDebounce {
    pub fn new(quiet: Duration) -> Self {
        Self {
            quiet,
            stable: None,
            pending: None,
            latest_note: None,
        }
    }

    pub fn note(&mut self, snapshot: NetworkSnapshot, now: Instant) {
        if self.latest_note.is_some_and(|previous| now < previous) {
            return;
        }
        self.latest_note = Some(now);
        let Some(stable) = &self.stable else {
            self.stable = Some(snapshot);
            return;
        };
        if stable == &snapshot {
            self.pending = None;
        } else if self
            .pending
            .as_ref()
            .is_none_or(|(previous, _)| previous != &snapshot)
        {
            self.pending = Some((snapshot, now));
        }
    }

    pub fn poll(&mut self, now: Instant) -> bool {
        let Some((_, since)) = &self.pending else {
            return false;
        };
        if now
            .checked_duration_since(*since)
            .is_none_or(|elapsed| elapsed < self.quiet)
        {
            return false;
        }
        self.stable = self.pending.take().map(|(snapshot, _)| snapshot);
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavigationPhase {
    Loading,
    Ready,
    Failed,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkChangeAction {
    None,
    RetryNow,
    Reload,
}

impl NetworkChangeAction {
    pub fn decide(phase: NavigationPhase) -> Self {
        match phase {
            NavigationPhase::Failed => Self::RetryNow,
            NavigationPhase::Loading => Self::Reload,
            NavigationPhase::Ready | NavigationPhase::Unavailable => Self::None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ServerReach {
    latest: Option<Instant>,
}

impl ServerReach {
    pub const RECENT: Duration = Duration::from_secs(30);

    pub fn note(&mut self, received: Instant) {
        if self.latest.is_none_or(|previous| received > previous) {
            self.latest = Some(received);
        }
    }

    pub fn recently(&self, now: Instant) -> bool {
        self.latest
            .and_then(|received| now.checked_duration_since(received))
            .is_some_and(|elapsed| elapsed <= Self::RECENT)
    }

    pub fn reset(&mut self) {
        self.latest = None;
    }
}

/// `StartMessages.Tls` of the C# app: a certificate or pin refusal says the VPN is not the problem.
pub const TLS_TEXT: &str = "A secure connection to DKU OJ could not be verified (certificate or security gateway). The VPN is not the problem. Your PC is still unlocked; ask your instructor or IT for help.";

/// The kinds of network failure the C# `FailureClassifier` tells apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkFailureKind {
    Network,
    Timeout,
    Tls,
    Proxy,
    Other,
}
