#![allow(dead_code)]

use fp_modes::university::{Clock, UniversityPolicy};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

pub const NOW: i64 = 1_800_000_000;

pub fn check(name: &str, ok: bool) {
    assert!(ok, "FAILED: {name}");
}

pub fn fake_clock(at: i64) -> (Arc<AtomicI64>, Clock) {
    let cell = Arc::new(AtomicI64::new(at));
    let c = cell.clone();
    (cell, Arc::new(move || c.load(Ordering::SeqCst)))
}

pub fn fixed_clock() -> Clock {
    fake_clock(NOW).1
}

pub fn s(items: &[&str]) -> Vec<String> {
    items.iter().map(|x| (*x).to_owned()).collect()
}

/// `new UniversityBrowserPolicy(secure)`: no approved pages yet.
pub fn policy(secure: bool) -> UniversityPolicy {
    UniversityPolicy::new(secure, fixed_clock())
}

/// The `Policy(sites, resources)` helper of NativeLockTests: secure gateway, valid for five minutes.
pub fn pol(sites: &[&str], resources: Option<&[&str]>) -> UniversityPolicy {
    let mut p = policy(true);
    let r = resources.map(s);
    p.set_references(&s(sites), NOW + 300, r.as_deref());
    p
}

pub fn hosts(p: &UniversityPolicy) -> Vec<String> {
    p.approved_pages()
        .iter()
        .map(|u| u.host_str().unwrap().to_owned())
        .collect()
}
