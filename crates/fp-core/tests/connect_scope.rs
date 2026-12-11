use fp_core::connect::{allowed, scope::*};
use url::Url;

fn u(raw: &str) -> Url {
    Url::parse(raw).unwrap()
}
fn list(entries: &[&str]) -> Vec<String> {
    entries.iter().map(|s| (*s).to_owned()).collect()
}
fn scope(entries: &[&str]) -> SignInScope {
    SignInScope::new(
        ExamSiteScope::new(u("https://quiz.example.edu/quiz"), &list(entries)).unwrap(),
    )
}
fn decide(
    s: &mut SignInScope,
    target: &str,
    kind: NavigationKind,
    from: Option<&str>,
    method: &str,
    nav: Option<u64>,
    main: bool,
) -> Verdict {
    s.decide(&NavigationAction {
        url: &u(target),
        main_frame: main,
        kind,
        navigation_id: nav,
        source: from.map(u).as_ref(),
        source_origin: None,
        method,
    })
}
const EXAM: &str = "https://quiz.example.edu/quiz";
const SSO: &str = "https://idp.uni.example/saml";
const DUO: &str = "https://api-1a2b3c4d.duosecurity.com/auth";

#[test]
fn wildcard_entries_reject_public_shared_and_country_suffixes() {
    for invalid in [
        "*.com",
        "*.co.uk",
        "*.github.io",
        "*.x.amazonaws.com",
        "*.blogspot.de",
        "*.x.blogspot.co.uk",
        "*.com.au",
        "*.edu.uz",
        "localhost",
        "127.0.0.1",
        "[::1]",
        "https://example.org",
        "example.org:443",
        "*. example.org",
        "*.0x7f.0.0.1",
        "exa mple.org",
    ] {
        assert!(allowed::normalized_entry(invalid).is_none(), "{invalid}");
    }
    for valid in [
        "*.example.org",
        "*.bbc.co.uk",
        "xn--e1afmkfd.xn--p1ai",
        "school.okta.com",
    ] {
        assert!(allowed::normalized_entry(valid).is_some(), "{valid}");
    }
    assert_eq!(
        allowed::normalized_entry(" WWW.EXAMPLE.ORG. ").as_deref(),
        Some("www.example.org")
    );
}

#[test]
fn allowed_hosts_have_label_boundaries_and_only_https_default_port() {
    let entries = list(&["*.example.org", "docs.python.org"]);
    for valid in [
        "https://example.org/",
        "https://a.b.example.org/",
        "https://www.docs.python.org/",
        "about:blank",
        "about:srcdoc#x",
    ] {
        assert!(allowed::frame_allowed(&u(valid), &entries), "{valid}");
    }
    for invalid in [
        "http://example.org/",
        "https://example.org:444/",
        "https://user@example.org/",
        "https://example.org.evil.net/",
        "https://evilexample.org/",
        "https://python.org/",
        "about:blank.evil",
    ] {
        assert!(!allowed::frame_allowed(&u(invalid), &entries), "{invalid}");
    }
}

#[test]
fn http_exam_allows_only_its_exact_origin_and_https_companions() {
    let scope = ExamSiteScope::new(
        u("http://exam.example:8080/quiz"),
        &list(&["calc.example.org"]),
    )
    .unwrap();
    assert!(scope.is_exam(&u("http://exam.example:8080/login")));
    for invalid in [
        "http://www.exam.example:8080/",
        "http://exam.example/",
        "https://exam.example:8080/",
        "http://user@exam.example:8080/",
    ] {
        assert!(!scope.is_exam(&u(invalid)), "{invalid}");
    }
    assert!(scope.is_declared(&u("https://calc.example.org/")));
    assert!(!scope.is_declared(&u("http://calc.example.org/")));
    assert!(!scope.scheme_ok(&u("http://127.0.0.1/")));
    let https = ExamSiteScope::new(u(EXAM), &[]).unwrap();
    assert!(!https.scheme_ok(&u("http://quiz.example.edu/")));
    assert!(https.is_exam(&u("https://www.quiz.example.edu/quiz")));
}

#[test]
fn declared_sites_and_frames_are_replaced_by_new_signed_list() {
    let mut s = scope(&["calc.example.org", "*.files.example.net", "*.github.io"]);
    assert!(s.site().is_declared(&u("https://calc.example.org/")));
    assert!(s.site().is_declared(&u("https://a.b.files.example.net/")));
    assert!(!s.site().is_declared(&u("https://evil.github.io/")));
    assert_eq!(
        decide(
            &mut s,
            "https://calc.example.org/",
            NavigationKind::Other,
            None,
            "GET",
            None,
            false
        ),
        Verdict::Allow
    );
    s.update_allowed(&list(&["other.example.org"]));
    assert!(!s.site().is_declared(&u("https://calc.example.org/")));
    assert!(s.site().is_declared(&u("https://other.example.org/")));
    assert!(s.hosts_for_wipe().contains(&"calc.example.org".to_owned()));
}

#[test]
fn tenants_cannot_be_entered_by_planted_links_forms_scripts_or_reload() {
    let mut s = scope(&[]);
    for tenant in [
        DUO,
        "https://evil.okta.com/",
        "https://evil.instructure.com/",
    ] {
        for kind in [
            NavigationKind::Link,
            NavigationKind::Form,
            NavigationKind::Other,
            NavigationKind::Reload,
        ] {
            assert!(
                matches!(
                    decide(&mut s, tenant, kind, Some(EXAM), "POST", None, true),
                    Verdict::Block(_)
                ),
                "{tenant} {kind:?}"
            );
        }
        assert_eq!(
            decide(
                &mut s,
                tenant,
                NavigationKind::Other,
                None,
                "GET",
                None,
                false
            ),
            Verdict::Allow
        );
        assert_eq!(
            decide(
                &mut s,
                "https://evil.example/",
                NavigationKind::Form,
                Some(tenant),
                "POST",
                None,
                true
            ),
            Verdict::Block(BlockReason::ThirdSiteForm)
        );
    }
}

#[test]
fn declared_site_links_require_exam_or_confirmed_chain_source() {
    let mut s = scope(&["calc.example.org", "idp.uni.example"]);
    let target = "https://calc.example.org/";
    assert_eq!(
        decide(
            &mut s,
            target,
            NavigationKind::Link,
            Some(EXAM),
            "GET",
            None,
            true
        ),
        Verdict::Allow
    );
    for source in [
        None,
        Some("https://evil.example/"),
        Some("https://login.live.com/"),
    ] {
        assert_eq!(
            decide(
                &mut s,
                target,
                NavigationKind::Link,
                source,
                "GET",
                None,
                true
            ),
            Verdict::Block(BlockReason::ThirdSiteLink)
        );
    }
    s.note_first_request(1, &u(EXAM));
    s.did_start(1);
    assert_eq!(
        decide(
            &mut s,
            SSO,
            NavigationKind::Other,
            None,
            "GET",
            Some(1),
            true
        ),
        Verdict::AllowPending
    );
    // Declared hosts answer even before the hop is confirmed; an undeclared one never does.
    assert!(!s.response_allowed(&u("https://undeclared.example/"), Some(1)));
    assert!(!s.in_scope(&u(SSO)));
    s.did_redirect(1);
    assert!(s.response_allowed(&u(SSO), Some(1)));
    assert!(s.in_scope(&u(SSO)));
    s.did_commit(&u(SSO), Some(1));
    s.did_end(1);
    assert_eq!(
        decide(
            &mut s,
            target,
            NavigationKind::Link,
            Some(SSO),
            "GET",
            None,
            true
        ),
        Verdict::Allow
    );
    assert_eq!(
        decide(
            &mut s,
            "https://evil.example/",
            NavigationKind::Link,
            Some(SSO),
            "GET",
            None,
            true
        ),
        Verdict::Block(BlockReason::ThirdSiteLink)
    );
}

#[test]
fn form_entered_saml_chain_may_hop_to_declared_idp_then_duo_with_three_host_cap() {
    let mut s = scope(&["idp-b.example", "idp-c.example"]);
    let second = "https://idp-b.example/saml";
    assert_eq!(
        decide(
            &mut s,
            SSO,
            NavigationKind::Form,
            Some(EXAM),
            "GET",
            None,
            true
        ),
        Verdict::Block(BlockReason::ThirdSiteForm)
    );
    assert_eq!(
        decide(
            &mut s,
            SSO,
            NavigationKind::Form,
            Some(EXAM),
            "POST",
            None,
            true
        ),
        Verdict::Allow
    );
    assert_eq!(
        decide(
            &mut s,
            second,
            NavigationKind::Link,
            Some(SSO),
            "GET",
            None,
            true
        ),
        Verdict::Block(BlockReason::ThirdSiteLink)
    );
    assert_eq!(
        decide(
            &mut s,
            "https://evil.example/",
            NavigationKind::Form,
            Some(SSO),
            "POST",
            None,
            true
        ),
        Verdict::Block(BlockReason::ThirdSiteForm)
    );
    assert_eq!(
        decide(
            &mut s,
            second,
            NavigationKind::Form,
            Some(SSO),
            "POST",
            None,
            true
        ),
        Verdict::Allow
    );
    assert_eq!(
        decide(
            &mut s,
            DUO,
            NavigationKind::Form,
            Some(second),
            "POST",
            None,
            true
        ),
        Verdict::Allow
    );
    assert_eq!(s.form_host_count(), 3);
    assert_eq!(
        decide(
            &mut s,
            "https://idp-c.example/",
            NavigationKind::Form,
            Some(DUO),
            "POST",
            None,
            true
        ),
        Verdict::Block(BlockReason::ThirdSiteForm)
    );
    assert_eq!(
        decide(
            &mut s,
            EXAM,
            NavigationKind::Form,
            Some(DUO),
            "POST",
            None,
            true
        ),
        Verdict::Allow
    );
    assert_eq!(s.form_host_count(), 3);
    s.did_commit(&u(EXAM), Some(2));
    assert_eq!(s.form_host_count(), 0);
    assert!(!s.in_scope(&u(SSO)));
}

#[test]
fn redirect_from_form_entered_host_does_not_gain_chain_authority() {
    let mut s = scope(&["idp.uni.example", "duo-side.example"]);
    assert_eq!(
        decide(
            &mut s,
            SSO,
            NavigationKind::Form,
            Some(EXAM),
            "POST",
            None,
            true
        ),
        Verdict::Allow
    );
    s.note_first_request(4, &u(SSO));
    s.did_start(4);
    let side = "https://duo-side.example/";
    assert_eq!(
        decide(
            &mut s,
            side,
            NavigationKind::Other,
            None,
            "GET",
            Some(4),
            true
        ),
        Verdict::AllowPending
    );
    s.did_redirect(4);
    assert_eq!(
        decide(
            &mut s,
            "https://third.example/",
            NavigationKind::Form,
            Some(side),
            "POST",
            None,
            true
        ),
        Verdict::Block(BlockReason::ThirdSiteForm)
    );
}

#[test]
fn confirmed_exam_sso_duo_chain_can_return_to_exam_and_records_wipe_hosts() {
    let mut s = scope(&["idp.uni.example"]);
    s.note_first_request(1, &u(EXAM));
    s.did_start(1);
    for target in [SSO, DUO, "https://idp.uni.example/done"] {
        assert_eq!(
            decide(
                &mut s,
                target,
                NavigationKind::Other,
                None,
                "GET",
                Some(1),
                true
            ),
            Verdict::AllowPending
        );
    }
    s.did_redirect(1);
    assert!(s.response_allowed(&u(DUO), Some(1)));
    assert_eq!(
        decide(&mut s, DUO, NavigationKind::Other, None, "GET", None, false),
        Verdict::Allow
    );
    s.did_commit(&u(SSO), Some(1));
    s.did_end(1);
    assert_eq!(
        decide(
            &mut s,
            EXAM,
            NavigationKind::Form,
            Some(SSO),
            "POST",
            None,
            true
        ),
        Verdict::Allow
    );
    s.did_commit(&u(EXAM), Some(2));
    assert!(!s.in_scope(&u(SSO)));
    for host in [
        "quiz.example.edu",
        "idp.uni.example",
        "duosecurity.com",
        "api-1a2b3c4d.duosecurity.com",
    ] {
        assert!(s.hosts_for_wipe().contains(&host.to_owned()));
    }
}

#[test]
fn unstarted_or_completed_navigation_cannot_grant_redirect_permissions() {
    let mut s = scope(&[]);
    s.note_first_request(1, &u(EXAM));
    assert_eq!(
        decide(
            &mut s,
            SSO,
            NavigationKind::Other,
            None,
            "GET",
            Some(1),
            true
        ),
        Verdict::Block(BlockReason::ThirdSiteScript)
    );
    s.did_start(1);
    s.did_end(1);
    assert_eq!(
        decide(
            &mut s,
            SSO,
            NavigationKind::Other,
            None,
            "GET",
            Some(1),
            true
        ),
        Verdict::Block(BlockReason::ThirdSiteScript)
    );
}

#[test]
fn explicitly_allowed_canvas_tenant_is_linkable_and_duo_is_api_only() {
    let s = scope(&["school.instructure.com"]);
    assert!(
        !s.site()
            .is_redirect_only(&u("https://school.instructure.com/"))
    );
    assert!(
        s.site()
            .is_redirect_only(&u("https://other.instructure.com/"))
    );
    assert!(is_duo_api_host("api-abc123.duosecurity.com"));
    for invalid in [
        "duosecurity.com",
        "api-.duosecurity.com",
        "api-a.b.duosecurity.com",
        "api-abc.duosecurity.com.evil.net",
    ] {
        assert!(!is_duo_api_host(invalid));
    }
}

#[test]
fn duo_chain_jumps_are_opt_in_require_recorded_chain_and_reset_on_site_return() {
    for kind in [
        NavigationKind::Other,
        NavigationKind::Link,
        NavigationKind::Form,
    ] {
        let mut s = SignInScope::new(
            ExamSiteScope::new(u(EXAM), &list(&["idp.uni.example"]))
                .unwrap()
                .with_duo_jumps_from_chain(),
        );
        for from in [EXAM, SSO] {
            assert!(matches!(
                decide(&mut s, DUO, kind, Some(from), "POST", None, true),
                Verdict::Block(_)
            ));
        }
        assert_eq!(
            decide(
                &mut s,
                SSO,
                NavigationKind::Form,
                Some(EXAM),
                "POST",
                None,
                true
            ),
            Verdict::Allow
        );
        assert!(matches!(
            decide(
                &mut s,
                DUO,
                NavigationKind::Form,
                Some(SSO),
                "GET",
                None,
                true
            ),
            Verdict::Block(_)
        ));
        assert_eq!(
            decide(&mut s, DUO, kind, Some(SSO), "POST", None, true),
            Verdict::Allow
        );
        assert!(
            s.hosts_for_wipe()
                .contains(&"api-1a2b3c4d.duosecurity.com".to_owned())
        );
        s.did_commit(&u(EXAM), None);
        assert!(matches!(
            decide(&mut s, DUO, kind, Some(SSO), "POST", None, true),
            Verdict::Block(_)
        ));
    }
    let mut defaults = scope(&["idp.uni.example"]);
    assert_eq!(
        decide(
            &mut defaults,
            SSO,
            NavigationKind::Form,
            Some(EXAM),
            "POST",
            None,
            true
        ),
        Verdict::Allow
    );
    assert!(matches!(
        decide(
            &mut defaults,
            DUO,
            NavigationKind::Other,
            Some(SSO),
            "GET",
            None,
            true
        ),
        Verdict::Block(_)
    ));
}

#[test]
fn opted_in_duo_jumps_are_bounded_and_do_not_admit_other_tenants_or_popups() {
    let mut s = SignInScope::new(
        ExamSiteScope::new(u(EXAM), &list(&["idp.uni.example"]))
            .unwrap()
            .with_duo_jumps_from_chain(),
    );
    assert_eq!(
        decide(
            &mut s,
            SSO,
            NavigationKind::Form,
            Some(EXAM),
            "POST",
            None,
            true
        ),
        Verdict::Allow
    );
    for target in [
        "http://api-a.duosecurity.com/",
        "https://api-a.duosecurity.com:8443/",
        "https://user@api-a.duosecurity.com/",
        "https://evil.duosecurity.com/",
        "https://api-a.duosecurity.com.evil.test/",
        "https://tenant.okta.com/",
    ] {
        assert!(
            matches!(
                decide(
                    &mut s,
                    target,
                    NavigationKind::Other,
                    Some(SSO),
                    "GET",
                    None,
                    true
                ),
                Verdict::Block(_)
            ),
            "{target}"
        );
    }
    for kind in [
        NavigationKind::Reload,
        NavigationKind::BackForward,
        NavigationKind::WindowOpen,
    ] {
        assert!(matches!(
            decide(&mut s, DUO, kind, Some(SSO), "GET", None, true),
            Verdict::Block(_)
        ));
    }
    for i in 0..MAX_SCOPE_HOSTS - 1 {
        let target = format!("https://api-{i}.duosecurity.com/");
        assert_eq!(
            decide(
                &mut s,
                &target,
                NavigationKind::Other,
                Some(SSO),
                "GET",
                None,
                true
            ),
            Verdict::Allow
        );
    }
    assert!(matches!(
        decide(
            &mut s,
            DUO,
            NavigationKind::Other,
            Some(SSO),
            "GET",
            None,
            true
        ),
        Verdict::Block(_)
    ));
}

#[test]
fn companion_site_aliases_and_extra_https_origins_are_explicit_and_credential_free() {
    let site = ExamSiteScope::new(u(EXAM), &[])
        .unwrap()
        .with_site_entries(&list(&["*.reference.example", "alternate.example"]))
        .with_extra_https_origins(&[
            u("https://auth.example:4431/"),
            u("http://wrong.example:4431/"),
            u("https://user@wrong.example:4431/"),
        ]);
    assert!(site.is_exam(&u("https://a.reference.example/page")));
    assert!(site.is_exam(&u("https://alternate.example/page")));
    for raw in [
        "http://alternate.example/",
        "https://alternate.example:8443/",
        "https://user@alternate.example/",
        "https://alternate.example.evil.test/",
    ] {
        assert!(!site.is_exam(&u(raw)), "{raw}");
    }
    assert!(site.is_declared(&u("https://auth.example:4431/login")));
    for raw in [
        "https://auth.example:4432/",
        "https://wrong.example:4431/",
        "https://user@auth.example:4431/",
        "http://auth.example:4431/",
    ] {
        assert!(!site.is_declared(&u(raw)), "{raw}");
    }
    assert!(
        !scope(&[])
            .site()
            .is_declared(&u("https://auth.example:4431/"))
    );
}

#[test]
fn a_cross_site_form_follows_only_the_strict_post_rules() {
    let mut s = scope(&[]);
    let post = |s: &mut SignInScope, target: &str, from: Option<&str>, method: &str| {
        decide(s, target, NavigationKind::Form, from, method, None, true)
    };
    // never a GET, never without a source page
    assert_eq!(
        post(&mut s, SSO, Some(EXAM), "GET"),
        Verdict::Block(BlockReason::ThirdSiteForm)
    );
    assert_eq!(
        post(&mut s, SSO, None, "POST"),
        Verdict::Block(BlockReason::ThirdSiteForm)
    );
    // only from the exam origin or a confirmed-chain host: a page nobody reached is no source
    for unrelated in [
        "https://random.example/page",
        "https://idp.uni.example/saml",
        "https://quiz.example.edu.evil.example/quiz",
    ] {
        assert_eq!(
            post(&mut s, "https://other.example/", Some(unrelated), "POST"),
            Verdict::Block(BlockReason::ThirdSiteForm),
            "{unrelated}"
        );
    }
    // never to a redirect-only tenant host from the exam page
    for tenant in [
        DUO,
        "https://evil.okta.com/",
        "https://evil.instructure.com/",
    ] {
        assert_eq!(
            post(&mut s, tenant, Some(EXAM), "POST"),
            Verdict::Block(BlockReason::ThirdSiteForm)
        );
    }
    assert_eq!(s.form_host_count(), 0);
    // the SAML POST binding from the exam page still works, and the hosts it enters are capped
    for host in ["a", "b", "c"] {
        assert_eq!(
            post(
                &mut s,
                &format!("https://{host}.idp.example/s"),
                Some(EXAM),
                "POST"
            ),
            Verdict::Allow
        );
    }
    assert_eq!(s.form_host_count(), 3);
    assert_eq!(
        post(&mut s, "https://d.idp.example/s", Some(EXAM), "POST"),
        Verdict::Block(BlockReason::ThirdSiteForm)
    );
    // an already entered host stays reachable from the exam page
    assert_eq!(
        post(&mut s, "https://a.idp.example/s", Some(EXAM), "POST"),
        Verdict::Allow
    );
    assert_eq!(s.form_host_count(), 3);
}

fn started(s: &mut SignInScope, nav: u64) {
    s.note_first_request(nav, &u(EXAM));
    s.did_start(nav);
}
fn hop(s: &mut SignInScope, nav: u64, target: &str) -> Verdict {
    decide(
        s,
        target,
        NavigationKind::Other,
        None,
        "GET",
        Some(nav),
        true,
    )
}

#[test]
fn open_redirect_from_the_exam_site_cannot_reach_an_undeclared_host() {
    let mut s = scope(&["idp.uni.example"]);
    started(&mut s, 1);
    assert_eq!(
        hop(&mut s, 1, "https://evil.example/landing"),
        Verdict::Block(BlockReason::RedirectNotAllowed)
    );
    s.did_redirect(1);
    assert!(!s.in_scope(&u("https://evil.example/landing")));
    assert!(!s.response_allowed(&u("https://evil.example/landing"), Some(1)));
    s.did_end(1);
    // Browsing evil.example afterwards is refused by every kind of navigation.
    for kind in [
        NavigationKind::Link,
        NavigationKind::Other,
        NavigationKind::Reload,
        NavigationKind::BackForward,
    ] {
        assert!(
            matches!(
                decide(
                    &mut s,
                    "https://evil.example/",
                    kind,
                    Some(EXAM),
                    "GET",
                    None,
                    true
                ),
                Verdict::Block(_)
            ),
            "{kind:?}"
        );
    }
}

#[test]
fn redirect_to_an_undeclared_host_from_a_sign_in_page_is_refused() {
    let mut s = scope(&["idp.uni.example"]);
    started(&mut s, 1);
    assert_eq!(hop(&mut s, 1, SSO), Verdict::AllowPending);
    assert_eq!(
        hop(&mut s, 1, "https://evil.example/"),
        Verdict::Block(BlockReason::RedirectNotAllowed)
    );
    s.did_end(1);
    assert!(!s.in_scope(&u("https://evil.example/")));
    // The admitted tenant is a chain page only: it cannot link on to the undeclared host.
    assert_eq!(
        decide(
            &mut s,
            "https://evil.example/",
            NavigationKind::Link,
            Some(SSO),
            "GET",
            None,
            true
        ),
        Verdict::Block(BlockReason::ThirdSiteLink)
    );
}

#[test]
fn default_sign_in_and_redirect_only_tenants_are_admitted_only_by_chain_redirects() {
    let mut s = scope(&[]);
    started(&mut s, 1);
    for target in [
        "https://login.microsoftonline.com/x",
        "https://school.okta.com/app",
        "https://school.instructure.com/login",
        "https://accounts.google.com/o/oauth2",
        DUO,
    ] {
        assert_eq!(hop(&mut s, 1, target), Verdict::AllowPending, "{target}");
    }
    // An exam navigation that was never started on an allowed page gets no redirect admission.
    assert!(matches!(
        hop(&mut s, 9, "https://school.okta.com/app"),
        Verdict::Block(_)
    ));
}

#[test]
fn redirect_chains_are_bounded_in_hops_and_in_distinct_hosts() {
    let long: Vec<String> = (0..MAX_REDIRECT_HOSTS + 2)
        .map(|n| format!("sso{n}.uni.example"))
        .collect();
    let refs: Vec<&str> = long.iter().map(String::as_str).collect();
    let mut s = scope(&refs);
    started(&mut s, 1);
    for n in 0..MAX_REDIRECT_HOSTS {
        assert_eq!(
            hop(&mut s, 1, &format!("https://sso{n}.uni.example/")),
            Verdict::AllowPending,
            "{n}"
        );
    }
    assert_eq!(
        hop(
            &mut s,
            1,
            &format!("https://sso{MAX_REDIRECT_HOSTS}.uni.example/")
        ),
        Verdict::Block(BlockReason::RedirectLimit)
    );
    s.did_end(1);
    // A chain of one host that bounces back and forth hits the hop bound.
    let mut s = scope(&["idp.uni.example", "idp2.uni.example"]);
    started(&mut s, 2);
    for n in 0..MAX_REDIRECT_HOPS {
        let target = if n % 2 == 0 {
            SSO
        } else {
            "https://idp2.uni.example/"
        };
        assert_eq!(hop(&mut s, 2, target), Verdict::AllowPending, "{n}");
    }
    assert_eq!(
        hop(&mut s, 2, SSO),
        Verdict::Block(BlockReason::RedirectLimit)
    );
    // The limit belongs to one navigation: a new one starts afresh.
    started(&mut s, 3);
    assert_eq!(hop(&mut s, 3, SSO), Verdict::AllowPending);
}

#[test]
fn a_real_length_duke_box_chain_fits_in_the_bounds() {
    let mut s = scope(&[
        "duke.app.box.com",
        "duke.account.box.com",
        "sso.services.box.net",
        "shib.oit.duke.edu",
    ]);
    started(&mut s, 1);
    for target in [
        "https://duke.account.box.com/login",
        "https://sso.services.box.net/sp/startSSO.ping",
        "https://shib.oit.duke.edu/idp/profile/SAML2/Redirect/SSO",
        "https://shib.oit.duke.edu/idp/profile/SAML2/Redirect/SSO?execution=e1s1",
        "https://shib.oit.duke.edu/idp/profile/SAML2/Redirect/SSO?execution=e1s2",
        DUO,
        "https://shib.oit.duke.edu/idp/profile/SAML2/Redirect/SSO?execution=e1s3",
        "https://sso.services.box.net/sp/ACS.saml2",
    ] {
        assert_eq!(hop(&mut s, 1, target), Verdict::AllowPending, "{target}");
    }
}

#[test]
fn admitted_hops_leave_scope_when_the_exam_page_commits_again() {
    let mut s = scope(&["idp.uni.example"]);
    started(&mut s, 1);
    assert_eq!(hop(&mut s, 1, SSO), Verdict::AllowPending);
    s.did_redirect(1);
    assert!(s.in_scope(&u(SSO)));
    s.did_commit(&u(EXAM), Some(1));
    s.did_end(1);
    assert!(!s.in_scope(&u(SSO)));
}
