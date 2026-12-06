//! Port of the NativeBrowserRequest, VpnPolicy, retry and reload parts of NativeLockTests.cs.

mod common;
use common::check;
use fp_modes::clipboard;
use fp_modes::native_request::*;
use fp_modes::vpn::*;

const CONFLICT: &str = r#"{"error":"This Mac code belongs to another exam or student."}"#;

fn body(reason: &str, error: &str) -> String {
    format!("{{\"error\":\"{error}\",\"reason\":\"{reason}\"}}")
}
fn inst(reason: &str) -> String {
    body(reason, "The instructor cannot take this exam.")
}

#[test]
fn requests() {
    check(
        "claim body carries the 8-character lock id",
        body_of("n-1", false, Some("K7QM3XPA")) == "nonce=n-1&confirm=1&lock=K7QM3XPA",
    );
    check(
        "recover body carries lock and unclean",
        body_of("n-1", true, Some("k7qm-3xpa")) == "nonce=n-1&confirm=1&unclean=1&lock=K7QM3XPA",
    );
    check(
        "no lock id or a malformed one sends no lock field",
        body_of("n-1", false, None) == "nonce=n-1&confirm=1"
            && body_of("n-1", false, Some("bad")) == "nonce=n-1&confirm=1",
    );
    check(
        "only claim and recover send the lock",
        sends_lock("claim/x")
            && sends_lock("recover/x")
            && !sends_lock("session/s/renew")
            && !sends_lock("session/s/abort"),
    );
    check(
        "the Mac code conflict is recognised",
        is_lock_conflict(Some(409), Some(CONFLICT)),
    );
    check(
        "the new wording of the same conflict is recognised too",
        is_lock_conflict(
            Some(409),
            Some(r#"{"error":"This lock belongs to another exam or student."}"#),
        ),
    );
    check(
        "other 409s, other statuses and bad bodies are not a conflict",
        !is_lock_conflict(
            Some(409),
            Some(r#"{"error":"Some answers are still pending."}"#),
        ) && !is_lock_conflict(Some(403), Some(CONFLICT))
            && !is_lock_conflict(Some(409), Some("nope"))
            && !is_lock_conflict(Some(409), None)
            && !is_lock_conflict(None, Some(CONFLICT))
            && !is_lock_conflict(Some(409), Some(&"x".repeat(5000))),
    );
    check(
        "the text keeps the PC locked and sends the student to the instructor",
        LOCK_CONFLICT_TEXT.contains("stays locked") && LOCK_CONFLICT_TEXT.contains("instructor"),
    );
    check(
        "claim and renew refusals fall back to recover, other paths do not",
        should_recover("claim/x", Some(409))
            && should_recover("session/s/renew", Some(403))
            && !should_recover("recover/x", Some(409))
            && !should_recover("claim/x", Some(500))
            && !should_recover("claim/x", None),
    );
    check(
        "the receipt text tells the student to ask the instructor",
        UNMATCHED_RECEIPT_TEXT.contains("instructor") && UNMATCHED_RECEIPT_TEXT.contains("locked"),
    );
}

fn body_of(nonce: &str, unclean: bool, lock: Option<&str>) -> String {
    fp_modes::native_request::body(nonce, unclean, lock)
}

#[test]
fn opener_refusals() {
    let r = parse_opener_refusal("claim/x", Some(403), Some(&inst("instructor")));
    check(
        "a valid instructor refusal is read, shown as written and retried every 30 s",
        r.as_ref().is_some_and(|r| {
            r.reason == Refusal::Instructor
                && r.text == "The instructor cannot take this exam."
                && r.fixed_delay_seconds() == Some(30.0)
        }),
    );
    check(
        "not_fairplay is slow too, not_open uses the normal renew pace",
        parse_opener_refusal("recover/x", Some(403), Some(&inst("not_fairplay")))
            .unwrap()
            .fixed_delay_seconds()
            == Some(30.0)
            && parse_opener_refusal(
                "claim/x",
                Some(403),
                Some(&body("not_open", "The exam is not open yet.")),
            )
            .unwrap()
            .fixed_delay_seconds()
            .is_none(),
    );
    for (reason, which) in [
        ("other_device", Refusal::OtherDevice),
        ("handed_in", Refusal::HandedIn),
        ("on_hold", Refusal::OnHold),
    ] {
        let b = body(
            reason,
            "This account already has an exam session on another device.",
        );
        let r = parse_opener_refusal("claim/x", Some(403), Some(&b));
        check(
            &format!("{reason} is read, shown, retried every 30 s and never recovers"),
            r.as_ref().is_some_and(|r| {
                r.reason == which
                    && r.fixed_delay_seconds() == Some(30.0)
                    && r.text.starts_with("This account")
            }) && classify("claim/x", Some(403), Some(&inst(reason))) == FailureKind::OpenerRefusal
                && classify("recover/x", Some(403), Some(&inst(reason)))
                    == FailureKind::OpenerRefusal,
        );
        check(
            &format!("{reason} is refused unless 403, claim or recover and well formed"),
            parse_opener_refusal("claim/x", Some(409), Some(&inst(reason))).is_none()
                && parse_opener_refusal("session/s/renew", Some(403), Some(&inst(reason)))
                    .is_none()
                && parse_opener_refusal(
                    "claim/x",
                    Some(403),
                    Some(&body(reason, &"a".repeat(201))),
                )
                .is_none()
                && parse_opener_refusal(
                    "claim/x",
                    Some(403),
                    Some(&(inst(reason) + &" ".repeat(4100))),
                )
                .is_none()
                && parse_opener_refusal("claim/x", Some(403), Some(&body(reason, "a\\u0000b")))
                    .unwrap()
                    .text
                    == "ab",
        );
    }
    check(
        "the old 'could not confirm' wording is gone",
        !BARE_REFUSAL_TEXT.contains("confirm")
            && !BUSY_TEXT.contains("confirm")
            && !UNVERIFIED_TEXT.contains("confirm"),
    );
    check(
        "only claim and recover and only 403",
        parse_opener_refusal("session/s/renew", Some(403), Some(&inst("instructor"))).is_none()
            && parse_opener_refusal("claim/x", Some(401), Some(&inst("instructor"))).is_none()
            && parse_opener_refusal("claim/x", None, Some(&inst("instructor"))).is_none()
            && parse_opener_refusal("claim/x", Some(409), Some(&inst("instructor"))).is_none(),
    );
    check(
        "an unknown or missing reason is refused",
        parse_opener_refusal("claim/x", Some(403), Some(&inst("unlock"))).is_none()
            && parse_opener_refusal("claim/x", Some(403), Some("{\"error\":\"x\"}")).is_none()
            && parse_opener_refusal("claim/x", Some(403), Some(&inst("Instructor"))).is_none()
            && parse_opener_refusal("claim/x", Some(403), Some("{\"error\":\"x\",\"reason\":3}"))
                .is_none(),
    );
    check(
        "an error that is not a string, or empty, is refused",
        parse_opener_refusal(
            "claim/x",
            Some(403),
            Some("{\"error\":5,\"reason\":\"instructor\"}"),
        )
        .is_none()
            && parse_opener_refusal(
                "claim/x",
                Some(403),
                Some("{\"error\":null,\"reason\":\"instructor\"}"),
            )
            .is_none()
            && parse_opener_refusal("claim/x", Some(403), Some(&body("instructor", ""))).is_none()
            && parse_opener_refusal("claim/x", Some(403), Some("[]")).is_none()
            && parse_opener_refusal("claim/x", Some(403), Some("nope")).is_none()
            && parse_opener_refusal("claim/x", Some(403), None).is_none(),
    );
    check(
        "an error longer than 200 characters is refused",
        parse_opener_refusal(
            "claim/x",
            Some(403),
            Some(&body("instructor", &"a".repeat(201))),
        )
        .is_none()
            && parse_opener_refusal(
                "claim/x",
                Some(403),
                Some(&body("instructor", &"a".repeat(200))),
            )
            .is_some(),
    );
    let ctl = parse_opener_refusal(
        "claim/x",
        Some(403),
        Some(&body(
            "instructor",
            "Not\\u0000 you\\u001b[31m\\r\\nhere\\u0007",
        )),
    );
    check(
        "control characters are stripped from the text",
        ctl.as_ref()
            .is_some_and(|c| c.text == "Not you[31mhere" && !c.text.chars().any(char::is_control))
            && parse_opener_refusal(
                "claim/x",
                Some(403),
                Some(&body("instructor", "\\u0007\\u0000")),
            )
            .is_none(),
    );
    check(
        "a 403 that is not that shape still falls back to recover as before",
        classify("claim/x", Some(403), Some("{\"error\":\"x\"}")) == FailureKind::Recover
            && classify("claim/x", Some(403), None) == FailureKind::Recover
            && classify("session/s/renew", Some(403), Some(&inst("instructor")))
                == FailureKind::Recover,
    );
    check(
        "the lock conflict still wins and is not an opener refusal",
        classify("claim/x", Some(409), Some(CONFLICT)) == FailureKind::LockConflict,
    );
}

#[test]
fn bare_refusals_and_reachability() {
    for path in ["claim/x", "recover/x"] {
        for status in [400u16, 401, 403, 404, 409, 422, 429] {
            for b in [
                None,
                Some(""),
                Some("<html>Forbidden</html>"),
                Some("{}"),
                Some("{\"detail\":\"x\"}"),
                Some("{\"error\":\"\"}"),
                Some("{\"error\":5}"),
                Some("[]"),
            ] {
                check(
                    &format!("bare: {path} {status} {b:?}"),
                    failure_notice(path, Some(status), b).as_deref() == Some(BARE_REFUSAL_TEXT),
                );
            }
        }
    }
    check(
        "bare: a bare 4xx on claim or recover",
        is_bare_refusal("claim/x", Some(403), None)
            && is_bare_refusal("recover/x", Some(404), Some("<html/>")),
    );
    check(
        "never when the OJ provided its own text (shown as written, controls stripped)",
        failure_notice(
            "claim/x",
            Some(403),
            Some("{\"error\":\"Exam closed for you.\"}"),
        )
        .as_deref()
            == Some("Exam closed for you.")
            && failure_notice("recover/x", Some(409), Some("{\"error\":\"Ab\\u0000c\"}"))
                .as_deref()
                == Some("Abc")
            && !is_bare_refusal("claim/x", Some(403), Some("{\"error\":\"x\"}")),
    );
    check(
        "not for page loads or other native paths, not for 2xx or 5xx",
        !is_bare_refusal("session/s/renew", Some(403), None)
            && !is_bare_refusal("claim/x", Some(200), None)
            && !is_bare_refusal("claim/x", Some(503), None)
            && !is_bare_refusal("claim/x", None, None),
    );
    check(
        "a server error or no answer says the OJ is busy, with no 'confirm'",
        failure_notice("claim/x", Some(503), None).as_deref() == Some(BUSY_TEXT)
            && failure_notice("recover/x", None, None).as_deref() == Some(BUSY_TEXT)
            && failure_notice("session/s/renew", Some(403), None).is_none(),
    );
    check(
        "an over-long OJ text is shown cut to the limit",
        oj_text(Some(&format!("{{\"error\":\"{}\"}}", "a".repeat(201)))).as_deref()
            == Some("a".repeat(MAX_REFUSAL_TEXT_LENGTH).as_str()),
    );
    check(
        "the gateway counts as reachable on any answer below 500",
        oj_reachable(Some(200), false)
            && oj_reachable(Some(302), false)
            && oj_reachable(Some(403), false)
            && oj_reachable(Some(404), false)
            && oj_reachable(Some(499), false),
    );
    check(
        "a server error, a transport error or no answer is not reachable",
        !oj_reachable(Some(500), false)
            && !oj_reachable(Some(503), false)
            && !oj_reachable(Some(200), true)
            && !oj_reachable(None, false)
            && !oj_reachable(None, true),
    );
    check(
        "a TLS failure says the VPN is not the problem and never asks for the VPN",
        TLS_TEXT.contains("VPN is not the problem")
            && !TLS_TEXT.contains("connect the university VPN")
            && notice_for(NetworkFailureKind::Tls) == TLS_TEXT
            && notice_for(NetworkFailureKind::Network) == BUSY_TEXT,
    );
}

#[test]
fn retry_and_prompt() {
    let mut r = LoadRetryPolicy::new();
    let got: Vec<f64> = (0..6).map(|_| r.failed()).collect();
    check(
        "2, 4, 8, 15 then every 30 s",
        got == [2.0, 4.0, 8.0, 15.0, 30.0, 30.0],
    );
    r.succeeded();
    check("a success starts the ladder again", r.failed() == 2.0);
    let mut p = LoadRetryPolicy::new();
    p.failed();
    check(
        "no prompt after one failure",
        !p.should_prompt(true, false, false),
    );
    p.failed();
    check(
        "no prompt without a VPN client",
        !p.should_prompt(false, false, false) && !p.prompted(),
    );
    check(
        "one prompt per lock",
        p.should_prompt(true, false, false) && !p.should_prompt(true, false, false),
    );
    let mut edge = NetworkEdge::default();
    check(
        "only a return of the network reloads",
        edge.update(true)
            && !edge.update(true)
            && !edge.update(false)
            && edge.update(true)
            && !edge.update(true),
    );

    let two = || {
        let mut x = LoadRetryPolicy::new();
        x.failed();
        x.failed();
        x
    };
    let mut a = two();
    check(
        "after repeated network failures with a client installed it is offered once",
        a.should_prompt(true, false, false) && !a.should_prompt(true, false, false),
    );
    let mut c = two();
    check(
        "not when the VPN adapter is up",
        !c.should_prompt(true, true, false) && !c.prompted(),
    );
    let mut ans = two();
    check(
        "not when the OJ host answered recently",
        !ans.should_prompt(true, false, true) && !ans.prompted(),
    );
    check(
        "still possible later once neither holds",
        ans.should_prompt(true, false, false),
    );
    check(
        "not without an installed client, not after one failure",
        !two().should_prompt(false, false, false)
            && !LoadRetryPolicy::new().should_prompt(true, false, false),
    );
    let mut cleared = two();
    cleared.failed();
    cleared.clear();
    check(
        "a good response clears the count, so the next failure starts the ladder again and no prompt is due",
        cleared.failures() == 0
            && cleared.failed() == 2.0
            && !cleared.should_prompt(true, false, false),
    );
    check(
        "a reachable host suppresses the prompt",
        !LoadRetryPolicy::new().should_prompt(true, false, true),
    );
}

const PF: &str = r"C:\Program Files (x86)";

#[test]
fn vpn_clients() {
    let c = clients(PF);
    check(
        "only the two Cisco GUI programs are offered",
        c.len() == 2
            && c[0].path == r"C:\Program Files (x86)\Cisco\Cisco Secure Client\UI\csc_ui.exe"
            && c[1].path
                == r"C:\Program Files (x86)\Cisco\Cisco AnyConnect Secure Mobility Client\vpnui.exe",
    );
    check(
        "the signer must be exactly Cisco Systems, Inc. with a valid signature",
        signer_accepted(true, Some("Cisco Systems, Inc."))
            && !signer_accepted(false, Some("Cisco Systems, Inc."))
            && !signer_accepted(true, Some("Cisco Systems, Inc"))
            && !signer_accepted(true, Some("cisco systems, inc."))
            && !signer_accepted(true, Some("Cisco Systems, Inc. Fake"))
            && !signer_accepted(true, None),
    );
    let may = |path: Option<&str>, signed: bool| may_hold_front(path, PF, &move || signed);
    check(
        "only the pinned GUI programs, signed, may hold the front",
        may(Some(&c[0].path), true)
            && may(Some(&c[1].path.to_lowercase()), true)
            && may(Some(&c[0].path.replace('\\', "/")), true)
            && !may(Some(&c[0].path), false)
            && !may(None, true)
            && !may(Some(""), true)
            && !may(
                Some(r"C:\Program Files (x86)\Cisco\Cisco Secure Client\UI\csc_ui.exe.exe"),
                true,
            )
            && !may(
                Some(r"C:\Program Files (x86)\Cisco\Cisco Secure Client\vpndownloader.exe"),
                true,
            )
            && !may(
                Some(r"C:\Program Files (x86)\Cisco\Cisco Secure Client\acuninstallhost.exe"),
                true,
            )
            && !may(
                Some(r"C:\Program Files (x86)\Cisco\Cisco Secure Client\Uninstall.exe"),
                true,
            )
            && !may(Some(r"C:\Users\student\csc_ui.exe"), true)
            && !may(
                Some(r"C:\Program Files (x86)\Cisco\Cisco Secure Client\UI\..\UI\csc_ui.exe"),
                true,
            ),
    );
    check(
        "an unsigned or untrusted client is not installed",
        installed(PF, &|_| true, &|_| false).is_none()
            && installed(PF, &|p| p.ends_with("vpnui.exe"), &|_| true).map(|c| c.name)
                == Some("Cisco AnyConnect")
            && installed(PF, &|_| true, &|_| true).map(|c| c.name) == Some("Cisco Secure Client")
            && installed(PF, &|_| false, &|_| true).is_none(),
    );
    check(
        "helpers are recognised as Cisco programs",
        [
            "vpndownloader.exe",
            "acuninstallhost.exe",
            "csc_ui.exe",
            "vpnui.exe",
            "Cisco Secure Client Uninstall.exe",
            "csc_vpnagent.exe",
            r"C:\x\Cisco\vpnagent.exe",
        ]
        .iter()
        .all(|n| is_cisco_image_name(n))
            && !is_cisco_image_name("notepad.exe")
            && !is_cisco_image_name("FairPlay.Shell.exe"),
    );
}

#[test]
fn vpn_budget() {
    let t0 = 5_000.0;
    let mut b = VpnWindowBudget::new(0.0);
    let until = b.request(t0);
    check(
        "one window lasts 300 s",
        until == Some(t0 + 300.0) && b.is_open(t0 + 299.0),
    );
    check(
        "a second window cannot overlap or renew the open one",
        b.request(t0 + 10.0).is_none() && b.open_until() == Some(t0 + 300.0),
    );
    check(
        "an expired window closes and counts its full time",
        !b.is_open(t0 + 301.0) && b.used() == 300.0,
    );
    let mut c = VpnWindowBudget::new(0.0);
    for i in 0..3 {
        c.request(t0 + f64::from(i) * 1000.0);
        c.close(t0 + f64::from(i) * 1000.0 + 400.0);
    }
    check(
        "three windows use the whole cap, a fourth is refused",
        c.used() == 900.0 && c.request(t0 + 5000.0).is_none() && !c.can_open(t0 + 5000.0),
    );
    let mut d = VpnWindowBudget::new(0.0);
    d.request(t0);
    d.close(t0 + 100.0);
    check(
        "closing early counts only what was used",
        d.used() == 100.0 && d.can_open(t0 + 101.0),
    );
    let mut e = VpnWindowBudget::new(0.0);
    e.request(t0);
    let mut f = VpnWindowBudget::new(e.committed());
    check(
        "a relaunch with 300 s committed leaves 600 s",
        f.used() == 300.0 && f.request(t0) == Some(t0 + 300.0),
    );
    let mut g = VpnWindowBudget::new(100_000.0);
    check(
        "a saved value is clamped to the cap",
        g.used() == 900.0 && g.request(t0).is_none(),
    );
    let mut h = VpnWindowBudget::new(700.0);
    check(
        "the last window is the remainder",
        h.request(t0) == Some(t0 + 200.0),
    );
    check(
        "a NaN or negative saved value is zero",
        VpnWindowBudget::new(f64::NAN).used() == 0.0 && VpnWindowBudget::new(-5.0).used() == 0.0,
    );
}

#[test]
fn reload_plan() {
    let start = "https://10.200.31.64:8443/";
    let mut nav = BrowserNavigation::new(start);
    check(
        "nothing to reload while the first load runs",
        nav.plan_reload(&|_| true).0 == ReloadAction::None,
    );
    nav.committed(&format!("{start}contest/a/problem/1"));
    nav.finished();
    let plan = nav.plan_reload(&|_| true);
    check(
        "reloads the CURRENT page, not the start page",
        plan.0 == ReloadAction::ReloadCurrent
            && plan.1.as_deref() == Some(format!("{start}contest/a/problem/1").as_str()),
    );
    nav.requested(&format!("{start}contest/a/problem/2"));
    nav.started();
    nav.failed();
    let plan = nav.plan_reload(&|_| true);
    check(
        "from the error page it loads the failed address again",
        plan.0 == ReloadAction::LoadRequested
            && plan.1.as_deref() == Some(format!("{start}contest/a/problem/2").as_str()),
    );
    check(
        "a target the host policy refuses is never loaded",
        nav.plan_reload(&|u| u.contains("problem/1")).0 == ReloadAction::None,
    );
    nav.started();
    check(
        "not while loading",
        nav.plan_reload(&|_| true).0 == ReloadAction::None && !nav.can_reload(),
    );
    nav.discarded();
    nav.finished();
    check(
        "a discarded page stays unavailable",
        !nav.can_reload() && nav.state() == Phase::Unavailable,
    );
}

#[test]
fn clipboard_separation() {
    check(
        "leaving the exam tab for a reference tab clears once",
        clipboard::should_clear(0, 1) && clipboard::should_clear(0, 3),
    );
    check(
        "switching back or between references or staying clears nothing",
        !clipboard::should_clear(1, 0)
            && !clipboard::should_clear(2, 0)
            && !clipboard::should_clear(1, 2)
            && !clipboard::should_clear(0, 0)
            && !clipboard::should_clear(0, -1)
            && !clipboard::should_clear(-1, 1),
    );
}
