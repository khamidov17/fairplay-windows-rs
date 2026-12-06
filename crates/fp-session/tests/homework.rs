//! Port of `HomeworkLoginTests.cs`, `HomeworkPanelTests.cs` and `HomeworkRememberTests.cs`.
use fp_session::bridge;
use fp_session::homework::*;
use serde_json::Value;

const START: &str = "https://oj.dukekunshan.edu.cn/login";
const FINISH: &str = "https://exam.example.org/homework/done";
const STATE: &str = "state-0123456789abcdef";
const TICKET: &str = "ticket-0123456789ab1";

fn hosts() -> Vec<String> {
    [
        "oj.dukekunshan.edu.cn",
        "*.dukekunshan.edu.cn",
        "login.microsoftonline.com",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}
fn make_with(resume: Option<&[String]>) -> HomeworkLogin {
    HomeworkLogin::try_create(
        Some(STATE),
        Some(START),
        Some(&hosts()),
        Some(FINISH),
        resume,
    )
    .unwrap()
}
fn make() -> HomeworkLogin {
    make_with(None)
}
fn nav(url: &str) -> HomeworkNav {
    make().on_navigation_starting(Some(url), true)
}
fn kind(url: &str) -> HomeworkNavKind {
    nav(url).kind
}
fn fin(t: &str, st: &str) -> String {
    format!("{FINISH}#ticket={t}&state={st}")
}
fn create(state: Option<&str>, start: &str, hs: &[String], finish: &str) -> Option<HomeworkLogin> {
    HomeworkLogin::try_create(state, Some(start), Some(hs), Some(finish), None)
}
use HomeworkNavKind::*;

#[test]
fn urls_allowed_and_refused() {
    let p = make();
    let a = |u: &str| p.is_allowed_url(Some(u));
    assert!(
        a(START)
            && a("https://login.microsoftonline.com/x?y=1")
            && a("https://sso.dukekunshan.edu.cn/a")
    );
    assert!(
        !a("http://oj.dukekunshan.edu.cn/login")
            && !a("file:///c:/x")
            && !a("ftp://oj.dukekunshan.edu.cn/")
            && !a("about:blank")
    );
    assert!(
        !a("https://dukekunshan.edu.cn.evil.com/")
            && !a("https://evildukekunshan.edu.cn/")
            && !a("https://x.dukekunshan.edu.cn.evil.com/")
    );
    assert!(!a("https://dukekunshan.edu.cn/"), "bare wildcard root");
    assert!(!a("https://xn--dukekunshan-q2a.edu.cn/") && !a("https://xn--oj.dukekunshan.edu.cn/"));
    assert!(
        !a("https://\u{43e}j.dukekunshan.edu.cn/"),
        "unicode look-alike"
    );
    assert!(
        !a("https://oj.dukekunshan.edu.cn@evil.com/")
            && !a("https://user:pw@oj.dukekunshan.edu.cn/")
    );
    assert!(!a("https://oj.dukekunshan.edu.cn:8443/") && !a("https://oj.dukekunshan.edu.cn:444/"));
    assert!(a("https://oj.dukekunshan.edu.cn:443/") && a("https://OJ.DukeKunShan.edu.cn/"));
    assert_eq!(kind("https://example.com/"), Block);
    assert_eq!(kind(START), Allow);
    assert_eq!(kind("not a url"), Block);
}

#[test]
fn creation_is_strict() {
    let h = hosts();
    assert!(create(Some(STATE), "https://evil.com/", &h, FINISH).is_none());
    assert!(create(Some(STATE), "http://oj.dukekunshan.edu.cn/", &h, FINISH).is_none());
    assert!(create(Some(STATE), START, &h, "http://exam.example.org/d").is_none());
    assert!(create(Some(STATE), START, &[], FINISH).is_none());
    assert!(
        create(
            Some(STATE),
            START,
            &["oj.dukekunshan.edu.cn".into(), "a b".into()],
            FINISH
        )
        .is_none()
    );
    assert!(create(Some(STATE), START, &["*.cn".into()], FINISH).is_none());
    assert!(
        create(Some(""), START, &h, FINISH).is_none() && create(None, START, &h, FINISH).is_none()
    );
    for bad in [
        "state with space 0123456789",
        "state.0123456789abcdef",
        "state=0123456789abcdef",
        &"s".repeat(15),
        &"s".repeat(129),
    ] {
        assert!(create(Some(bad), START, &h, FINISH).is_none(), "{bad}");
    }
    for ok in [&"s".repeat(16), &"s".repeat(128)] {
        assert!(create(Some(ok), START, &h, FINISH).is_some());
    }
    assert_eq!(PAGE_FAILED_MESSAGE, "The sign-in page stopped working");
}

#[test]
fn finish_rules() {
    let ok = nav(&fin(TICKET, STATE));
    assert!(ok.kind == Finish && ok.ticket.as_deref() == Some(TICKET));
    assert_eq!(
        nav(&format!("{FINISH}#state={STATE}&ticket=tkn-0123456789abc9"))
            .ticket
            .as_deref(),
        Some("tkn-0123456789abc9")
    );
    assert_eq!(
        kind(&format!("{FINISH}/x#ticket={TICKET}&state={STATE}")),
        Finish
    );
    assert_eq!(
        nav(&format!(
            "{FINISH}#ticket=a%2Db-0123456789abcd&state={STATE}"
        ))
        .ticket
        .as_deref(),
        Some("a-b-0123456789abcd")
    );
    assert_eq!(
        kind(&format!("{FINISH}evil#ticket={TICKET}&state={STATE}")),
        Block
    );
    assert_eq!(
        kind(&format!(
            "https://evil.com/homework/done#ticket={TICKET}&state={STATE}"
        )),
        Block
    );
    assert_eq!(
        kind(&format!(
            "http://exam.example.org/homework/done#ticket={TICKET}&state={STATE}"
        )),
        Block
    );
    assert_eq!(
        kind(&format!(
            "{FINISH}#ticket={TICKET}&state=other-0123456789abcdef"
        )),
        IgnoreFinish
    );
    let mut p = make();
    assert_eq!(
        p.on_navigation_starting(
            Some(&format!(
                "{FINISH}#ticket={TICKET}&state=bad-0123456789abcdefg"
            )),
            true
        )
        .kind,
        IgnoreFinish
    );
    assert_eq!(
        p.on_navigation_starting(
            Some(&format!("{FINISH}#ticket=tkn-0123456789abc2&state={STATE}")),
            true
        )
        .ticket
        .as_deref(),
        Some("tkn-0123456789abc2")
    );
    for u in [
        format!("{FINISH}#ticket={TICKET}"),
        format!("{FINISH}#state={STATE}"),
        FINISH.to_owned(),
        format!("{FINISH}?ticket={TICKET}&state={STATE}"),
        format!("{FINISH}#ticket=&state={STATE}"),
    ] {
        assert_ne!(kind(&u), Finish, "{u}");
    }
    assert_eq!(
        make()
            .on_navigation_starting(Some(&fin(TICKET, STATE)), false)
            .kind,
        Block,
        "subframe"
    );
    assert_ne!(kind(FINISH), Allow, "the finish url is never loaded");
}

#[test]
fn finish_hardening() {
    assert_eq!(
        kind(&format!(
            "{FINISH}#ticket={TICKET}&ticket={TICKET}&state={STATE}"
        )),
        IgnoreFinish
    );
    assert_eq!(
        kind(&format!(
            "{FINISH}#ticket={TICKET}&state={STATE}&state={STATE}"
        )),
        IgnoreFinish
    );
    assert_eq!(
        kind(&format!("{FINISH}#x=1&x=2&ticket={TICKET}&state={STATE}")),
        Finish
    );
    assert_eq!(
        kind(&format!(
            "https://exam.example.org/homework/done-evil#ticket={TICKET}&state={STATE}"
        )),
        Block
    );
    assert_eq!(
        kind(&format!(
            "https://exam.example.org:8443/homework/done#ticket={TICKET}&state={STATE}"
        )),
        Block
    );
    for t in [
        "bad ticket!",
        "a%2Bb-0123456789abcd",
        "a%3Db-0123456789abcd",
        "a.b-0123456789abcd",
        "%C3%A9bcdefghijklmnopq",
        &"a".repeat(15),
        &"a".repeat(129),
    ] {
        assert_eq!(kind(&fin(t, STATE)), IgnoreFinish, "{t}");
    }
    assert_eq!(kind(&fin(&"a".repeat(16), STATE)), Finish);
    assert_eq!(kind(&fin(&"A".repeat(128), STATE)), Finish);
    assert_eq!(
        nav(&fin("A_b-C_d-E_f-G_h-", STATE)).ticket.as_deref(),
        Some("A_b-C_d-E_f-G_h-")
    );
    let mut wrong = make();
    assert_eq!(
        wrong
            .on_navigation_starting(Some(&fin("bad!", STATE)), true)
            .kind,
        IgnoreFinish
    );
    assert_eq!(
        wrong
            .on_navigation_starting(Some(&fin(TICKET, STATE)), true)
            .kind,
        Finish
    );
}

#[test]
fn resume_rules() {
    let mut r = make();
    assert!(r.should_resume(Some("https://oj.dukekunshan.edu.cn/")));
    assert!(!r.should_resume(Some("https://oj.dukekunshan.edu.cn/problems")));
    assert!(!r.should_resume(Some("https://login.microsoftonline.com/")));
    assert!(
        r.should_resume(Some("https://oj.dukekunshan.edu.cn/"))
            && r.should_resume(Some("https://oj.dukekunshan.edu.cn/"))
    );
    assert!(
        !r.should_resume(Some("https://oj.dukekunshan.edu.cn/")),
        "no 4th resume"
    );
    let paths = vec!["/home".to_owned(), "/dashboard".to_owned()];
    let mut rp = make_with(Some(&paths));
    assert!(
        rp.should_resume(Some("https://oj.dukekunshan.edu.cn/dashboard"))
            && !rp.should_resume(Some("https://oj.dukekunshan.edu.cn/"))
    );
    let mut rf = make();
    rf.on_navigation_starting(Some(&fin(TICKET, STATE)), true);
    assert!(!rf.should_resume(Some("https://oj.dukekunshan.edu.cn/")));
    assert!(
        HomeworkLogin::try_create(
            Some(STATE),
            Some(START),
            Some(&hosts()),
            Some(FINISH),
            Some(&["no-slash".to_owned()])
        )
        .is_none()
    );
}

#[test]
fn refusals_and_results() {
    assert_eq!(
        HomeworkLogin::refuse_reason(true, false, false, false),
        Some("Not available during an exam")
    );
    assert_eq!(
        HomeworkLogin::refuse_reason(false, true, false, false),
        Some("Not available during an exam")
    );
    assert_eq!(
        HomeworkLogin::refuse_reason(false, false, true, false),
        Some("Not available during an exam")
    );
    assert_eq!(
        HomeworkLogin::refuse_reason(false, false, false, true),
        Some("Not available during an exam")
    );
    assert_eq!(
        HomeworkLogin::refuse_reason(false, false, false, false),
        None
    );
    let cmd = bridge::parse(r#"{"action":"openHomeworkLogin","state":"state-0123456789abcdef","start_url":"https://oj.dukekunshan.edu.cn/login","allowed_hosts":["oj.dukekunshan.edu.cn","*.x.cn"],"finish_url":"https://exam.example.org/homework/done","resume_paths":["/","/home"]}"#).unwrap();
    assert!(
        HomeworkLogin::try_create(
            cmd.state.as_deref(),
            cmd.start_url.as_deref(),
            cmd.allowed_hosts.as_deref(),
            cmd.finish_url.as_deref(),
            cmd.resume_paths.as_deref()
        )
        .is_some()
    );
    let t = HomeworkLogin::result_ticket(STATE, TICKET);
    assert!(t["type"] == "homeworkLoginResult" && t["state"] == STATE && t["ticket"] == TICKET);
    assert_eq!(HomeworkLogin::result_cancelled(STATE)["cancelled"], true);
    let e = HomeworkLogin::result_error(STATE, "Not available during an exam");
    assert!(e["error"] == "Not available during an exam" && e["state"] == STATE);
    assert_eq!(HomeworkLogin::host_of(Some("https://OJ.x.cn/a")), "oj.x.cn");
    assert_eq!(HomeworkLogin::host_of(Some("http://oj.x.cn/a")), "");
}

#[test]
fn panel_decisions() {
    let busy = Some(NOT_DURING_EXAM);
    use HomeworkOpenDecision::*;
    assert_eq!(HomeworkPanel::decide_open(None, false, true, true), Open);
    assert_eq!(HomeworkPanel::decide_open(busy, false, true, true), Refused);
    assert_eq!(HomeworkPanel::decide_open(busy, true, true, true), Refused);
    assert_eq!(
        HomeworkPanel::decide_open(None, true, true, true),
        AlreadyOpen
    );
    assert_eq!(
        HomeworkPanel::decide_open(None, false, false, true),
        BadParameters
    );
    assert_eq!(HomeworkPanel::decide_open(None, false, true, false), NoHost);
    assert!(
        HomeworkPanel::panel_visible(true, false) && !HomeworkPanel::main_web_visible(true, false)
    );
    assert!(
        !HomeworkPanel::panel_visible(true, true) && !HomeworkPanel::main_web_visible(true, true)
    );
    assert!(
        !HomeworkPanel::panel_visible(false, false)
            && HomeworkPanel::main_web_visible(false, false)
    );
    assert!(!HomeworkPanel::main_web_visible(false, true));
    for open in [false, true] {
        for blocking in [false, true] {
            assert!(
                !(HomeworkPanel::panel_visible(open, blocking)
                    && HomeworkPanel::main_web_visible(open, blocking))
            );
        }
    }
    use bridge::actions as a;
    for act in [
        a::LOCK,
        a::PRE_LOCK,
        a::SESSION,
        a::OPEN_EXTERNAL,
        a::DEVICE_TEST_START,
    ] {
        assert!(HomeworkPanel::closes_on(Some(act)), "{act}");
    }
    assert!(
        !HomeworkPanel::closes_on(Some(a::OPEN_HOMEWORK_LOGIN))
            && !HomeworkPanel::closes_on(Some(a::CLEAR_HOMEWORK_LOGIN))
    );
    assert!(!HomeworkPanel::closes_on(Some(a::OPEN_BOX)) && !HomeworkPanel::closes_on(None));
    assert_eq!(
        HomeworkPanel::focus_target(true, false, false),
        PageFocus::Homework
    );
    assert_eq!(
        HomeworkPanel::focus_target(false, true, false),
        PageFocus::Box
    );
    assert_eq!(
        HomeworkPanel::focus_target(false, false, false),
        PageFocus::Main
    );
    assert!(
        [(true, false), (false, true), (false, false)]
            .iter()
            .all(|&(h, b)| HomeworkPanel::focus_target(h, b, true) == PageFocus::None)
    );
    for hw in [false, true] {
        for bx in [false, true] {
            for blocking in [false, true] {
                assert!(
                    !((hw || bx)
                        && HomeworkPanel::focus_target(hw, bx, blocking) == PageFocus::Main)
                );
            }
        }
    }
}

// ---- remember ----

fn remember(can: bool) -> HomeworkRemember<MemoryRememberStore> {
    HomeworkRemember::new(MemoryRememberStore::default(), move || can)
}
fn unlock(
    r: &mut HomeworkRemember<MemoryRememberStore>,
    busy: bool,
    res: RememberGateResult,
) -> (Value, Vec<String>) {
    let mut asked = Vec::new();
    let v = r.unlock(&|| busy, &mut |reason| {
        asked.push(reason.to_owned());
        res
    });
    (v, asked)
}

#[test]
fn remember_state_and_save() {
    let mut r = remember(true);
    assert!(r.state_value()["available"] == true && r.state_value()["name"].is_null());
    r.save(Some("secret-token-value"), Some(" Ava "));
    assert_eq!(r.state_value()["name"], "Ava");
    assert!(!r.state_value().to_string().contains("secret-token-value"));
    assert!(
        bridge::state(false, "1", false, None, false, Some(r.state_value()))
            .get("homeworkRemember")
            .is_some()
    );
    assert!(
        bridge::state(false, "1", false, None, false, None)
            .get("homeworkRemember")
            .is_none()
    );

    let mut a = remember(false);
    assert_eq!(a.state_value()["available"], false);
    assert_eq!(
        unlock(&mut a, false, RememberGateResult::Passed).0["error"],
        REMEMBER_UNAVAILABLE
    );
    let b = HomeworkRemember::new(
        MemoryRememberStore {
            working: false,
            ..MemoryRememberStore::default()
        },
        || true,
    );
    assert!(b.state_value()["available"] == false && b.state_value()["name"].is_null());

    a.save(Some("t"), Some("n"));
    assert!(a.store().name().is_none());
    let mut c = remember(true);
    c.save(Some(""), Some("n"));
    c.save(Some(&"x".repeat(5000)), Some("n"));
    c.save(None, Some("n"));
    c.save(Some("t"), None);
    assert!(c.store().name().is_none());
    c.save(Some(&"x".repeat(4096)), Some(&"n".repeat(500)));
    assert_eq!(
        c.store().name().unwrap().len(),
        HomeworkRemember::<MemoryRememberStore>::MAX_NAME_LENGTH
    );
    let mut d = remember(true);
    d.save(Some("one"), Some("A"));
    d.save(Some("two"), Some("B"));
    assert!(
        d.store().load().unwrap().as_deref() == Some("two")
            && d.store().name().as_deref() == Some("B")
    );
}

#[test]
fn remember_unlock_flow() {
    let mut r = remember(true);
    r.save(Some("tok"), Some("A"));
    let (o, asked) = unlock(&mut r, false, RememberGateResult::Passed);
    assert!(
        o["type"] == "rememberResult"
            && o["token"] == "tok"
            && asked == ["Sign in to your homework"]
    );
    for res in [RememberGateResult::Cancelled, RememberGateResult::Failed] {
        let mut r = HomeworkRemember::new(
            MemoryRememberStore {
                fail_load: true,
                ..Default::default()
            },
            || true,
        );
        r.save(Some("tok"), Some("A"));
        let (o, _) = unlock(&mut r, false, res);
        assert!(
            o["cancelled"] == true && o.get("token").is_none() && o.get("error").is_none(),
            "{res:?} prompt never reads the token"
        );
    }
    let mut r = remember(true);
    r.save(Some("tok"), Some("A"));
    let (o, asked) = unlock(&mut r, true, RememberGateResult::Passed);
    assert!(o["error"] == "Not available during an exam" && asked.is_empty());
    let mut r = remember(true);
    assert_eq!(
        unlock(&mut r, false, RememberGateResult::Passed).0["error"],
        REMEMBER_NOTHING_STORED
    );
    r.save(Some("tok"), Some("A"));
    let mut r2 = HomeworkRemember::new(
        MemoryRememberStore {
            fail_load: true,
            ..Default::default()
        },
        || true,
    );
    r2.save(Some("tok"), Some("A"));
    assert_eq!(
        unlock(&mut r2, false, RememberGateResult::Passed).0["error"],
        REMEMBER_STORE_FAILED
    );
    r.forget();
    assert!(r.store().name().is_none() && r.state_value()["name"].is_null());
    let m = bridge::parse(r#"{"action":"rememberSave","token":"t","name":"Ava"}"#).unwrap();
    assert!(
        m.token.as_deref() == Some("t")
            && m.remember_name.as_deref() == Some("Ava")
            && HomeworkRemember::<MemoryRememberStore>::is_action(Some(&m.action))
    );
    assert!(!HomeworkRemember::<MemoryRememberStore>::is_action(Some(
        "hello"
    )));
}

#[test]
fn remember_save_drops_the_old_item_on_every_failure() {
    let mut r = remember(true);
    assert!(
        r.save(Some("old-token-value"), Some("Ava"))
            && r.store().load().unwrap().as_deref() == Some("old-token-value")
    );
    assert!(!r.save(Some(""), Some("Ava")) && r.store().load().unwrap().is_none());
    r.save(Some("old-token-value"), Some("Ava"));
    assert!(!r.save(Some("new-token"), None) && r.store().load().unwrap().is_none());
    r.save(Some("old-token-value"), Some("Ava"));
    assert!(!r.save(Some(&"x".repeat(4097)), Some("Ava")) && r.store().load().unwrap().is_none());

    struct Failing(Option<(String, String)>);
    impl RememberStore for Failing {
        fn is_working(&self) -> bool {
            true
        }
        fn save(&mut self, token: &str, name: &str) -> Result<(), StoreError> {
            if self.0.as_ref().is_some_and(|(t, _)| t != token) {
                return Err(StoreError);
            }
            self.0 = Some((token.into(), name.into()));
            Ok(())
        }
        fn load(&self) -> Result<Option<String>, StoreError> {
            Ok(self.0.as_ref().map(|(t, _)| t.clone()))
        }
        fn forget(&mut self) {
            self.0 = None;
        }
        fn name(&self) -> Option<String> {
            self.0.as_ref().map(|(_, n)| n.clone())
        }
    }
    let mut f = HomeworkRemember::new(Failing(None), || true);
    f.save(Some("old-token-value"), Some("Ava"));
    assert!(!f.save(Some("new-token"), Some("Ava")) && f.store().name().is_none());

    let mut off = HomeworkRemember::new(MemoryRememberStore::default(), || false);
    off.save(Some("x"), Some("y"));
    let s = HomeworkRemember::<MemoryRememberStore>::save_result(true);
    assert!(
        s["saved"] == true
            && s["type"] == "rememberResult"
            && s.get("token").is_none()
            && s.get("cancelled").is_none()
            && s.get("error").is_none()
    );
    assert_eq!(
        HomeworkRemember::<MemoryRememberStore>::save_result(false)["saved"],
        false
    );
}

#[test]
fn a_lock_that_starts_during_the_prompt_gets_no_token() {
    let mut r = remember(true);
    r.save(Some("secret-token-value"), Some("Ava"));
    let busy = std::cell::Cell::new(false);
    let res = r.unlock(&|| busy.get(), &mut |_| {
        busy.set(true);
        RememberGateResult::Passed
    });
    assert!(res["error"] == NOT_DURING_EXAM && res.get("token").is_none());
    let mut ok = remember(true);
    ok.save(Some("secret-token-value"), Some("Ava"));
    assert_eq!(
        ok.unlock(&|| false, &mut |_| RememberGateResult::Passed)["token"],
        "secret-token-value"
    );
    // the prompt guard: a second begin while one runs is refused
    ok.begin_unlock(false).unwrap();
    assert_eq!(
        ok.begin_unlock(false).unwrap_err()["error"],
        REMEMBER_UNAVAILABLE
    );
    ok.finish_unlock(RememberGateResult::Cancelled, false);
    assert!(ok.begin_unlock(false).is_ok());
}

#[test]
fn remember_limits_match_dotnet_utf16_and_failed_rotation_forgets_prior_token() {
    let mut value = remember(true);
    assert!(value.save(Some(&"😀".repeat(2048)), Some(&"😀".repeat(101))));
    assert_eq!(value.store().name().unwrap(), "😀".repeat(100));
    assert!(!value.save(Some(&"😀".repeat(2049)), Some("name")));
    assert!(value.store().load().unwrap().is_none());
    assert!(value.save(Some("token"), Some(&format!("{}😀", "n".repeat(199)))));
    assert_eq!(
        value.store().name().unwrap(),
        format!("{}�", "n".repeat(199))
    );
}
