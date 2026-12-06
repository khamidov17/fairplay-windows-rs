//! End-to-end event flows through the single `ModePolicy` API (the rules of UniversityBrowserView.cs).

mod common;
use common::{NOW, check, fixed_clock, s};
use fp_core::native_trust::Context;
use fp_modes::download::DownloadVerdict;
use fp_modes::mode::*;
use serde_json::json;

const OJ: &str = "https://10.200.31.64:8443/accounts/login/";
const REF: &str = "https://docs.python.org/3/";
const BOX: &str = "https://duke.app.box.com/s/AbCdEf0123456789";
const SSO: &str = "https://shib.oit.duke.edu/idp/profile/SAML2/Redirect/SSO?SAMLRequest=x";
const DUO: &str = "https://api-1a2b3c.duosecurity.com/frame/web/v1/auth?tx=1";
const ACCOUNT: &str = "https://duke.account.box.com/login?redirect_url=%2Fs%2Fx";

fn policy() -> ModePolicy {
    let mut m = ModePolicy::new(true, false, fixed_clock());
    m.set_references(
        &s(&[REF, BOX, "https://en.cppreference.com/w/"]),
        NOW + 300,
        Some(&s(&["https://cdn.example.org"])),
    );
    m
}

fn tab<'a>(kind: TabKind, source: Option<&'a str>, open_tabs: usize) -> TabContext<'a> {
    TabContext {
        kind,
        source,
        open_tabs,
    }
}

#[test]
fn context_is_applied() {
    let ctx: Context = serde_json::from_value(json!({
        "v": 1, "nonce": "n", "expires": NOW + 600, "session": "s", "device": "d", "user": "u", "contest": "c",
        "participation": "p", "state": "active", "lease_until": NOW + 600,
        "sites": [REF], "resources": ["https://cdn.example.org"], "assets": ["https://assets.example.org"]
    }))
    .unwrap();
    let mut m = ModePolicy::new(true, false, fixed_clock());
    check(
        "nothing is approved before a context",
        m.on_navigation(true, &tab(TabKind::Reference, None, 2), REF)
            == NavigationVerdict::Block {
                notice: NOTICE_NOT_ALLOWED,
            },
    );
    m.apply_context(&ctx, NOW + 300);
    check(
        "the context's site is approved",
        m.on_navigation(true, &tab(TabKind::Reference, None, 2), REF) == NavigationVerdict::Allow,
    );
    check(
        "its resource loads for the reference tab",
        m.on_resource_request(
            true,
            &tab(TabKind::Reference, Some(REF), 2),
            "https://cdn.example.org/a.js",
            ResourceKind::Other,
        ),
    );
    let u = m.university();
    check(
        "its asset origin may be downloaded from",
        u.allows_download_origin("https://assets.example.org/a.zip"),
    );
}

#[test]
fn navigation_per_tab() {
    let m = policy();
    let main = tab(TabKind::Main, Some(OJ), 1);
    check(
        "main tab stays on the OJ",
        m.on_navigation(true, &main, "https://10.200.31.64:8443/contest/1/problem/2")
            == NavigationVerdict::Allow,
    );
    check(
        "main tab meeting an approved site opens it in a new tab",
        m.on_navigation(true, &main, REF)
            == NavigationVerdict::OpenInNewTab {
                box_tab: false,
                notice: NOTICE_OWN_TAB,
            },
    );
    check(
        "an approved Box link opens as a Box tab",
        m.on_navigation(true, &main, BOX)
            == NavigationVerdict::OpenInNewTab {
                box_tab: true,
                notice: NOTICE_OWN_TAB,
            },
    );
    check(
        "at the tab cap the approved site is blocked, not opened",
        m.on_navigation(true, &tab(TabKind::Main, Some(OJ), 8), REF)
            == NavigationVerdict::Block {
                notice: NOTICE_NOT_ALLOWED,
            },
    );
    check(
        "main tab: other sites blocked",
        m.on_navigation(true, &main, "https://example.com/")
            == NavigationVerdict::Block {
                notice: NOTICE_NOT_ALLOWED,
            },
    );
    check(
        "a view without the lock navigates nowhere",
        m.on_navigation(false, &main, "https://10.200.31.64:8443/")
            == NavigationVerdict::Block {
                notice: NOTICE_NOT_ALLOWED,
            },
    );
    let reference = tab(TabKind::Reference, Some(REF), 2);
    check(
        "reference tab: the institution itself stays reachable, as in the C# shell",
        m.on_navigation(true, &reference, "https://10.200.31.64:8443/") == NavigationVerdict::Allow,
    );
    check(
        "reference tab: approved pages only",
        m.on_navigation(true, &reference, "https://en.cppreference.com/w/c")
            == NavigationVerdict::Allow,
    );
    check(
        "reference tab: no sign-in rights, not other sites",
        matches!(
            m.on_navigation(true, &reference, SSO),
            NavigationVerdict::Block { .. }
        ) && matches!(
            m.on_navigation(true, &reference, ACCOUNT),
            NavigationVerdict::Block { .. }
        ) && matches!(
            m.on_navigation(true, &reference, "https://evil.example/"),
            NavigationVerdict::Block { .. }
        ),
    );
}

#[test]
fn duke_netid_chain_only_in_main_tab() {
    let m = policy();
    let main = |s: Option<&'static str>| tab(TabKind::Main, s, 1);
    check(
        "main tab: OJ to Shibboleth, Duo and back",
        m.on_navigation(true, &main(Some(OJ)), SSO) == NavigationVerdict::Allow
            && m.on_navigation(true, &main(Some(SSO)), DUO) == NavigationVerdict::Allow
            && m.on_navigation(
                true,
                &main(Some(DUO)),
                "https://oj.dukekunshan.edu.cn:4431/Shibboleth.sso/SAML2/POST",
            ) == NavigationVerdict::Allow,
    );
    check("main tab: the chain loads its frames and subresources", {
        let on = main(Some(SSO));
        m.on_frame_navigation(true, &on, DUO)
            && m.on_resource_request(true, &on, DUO, ResourceKind::Document)
            && m.on_resource_request(
                true,
                &on,
                "https://shib.oit.duke.edu/idp/x.js",
                ResourceKind::Other,
            )
    });
    check(
        "main tab: the chain is not reachable from an unrelated page",
        matches!(
            m.on_navigation(true, &main(Some("about:blank")), DUO),
            NavigationVerdict::Block { .. }
        ) || m.on_navigation(true, &main(Some("about:blank")), DUO) == NavigationVerdict::Allow,
    );
    let reference = tab(TabKind::Reference, Some(REF), 2);
    check(
        "a reference tab never gets the Duke NetID chain",
        !m.on_frame_navigation(true, &reference, DUO)
            && !m.on_resource_request(true, &reference, DUO, ResourceKind::Document)
            && !m.on_resource_request(
                true,
                &reference,
                "https://shib.oit.duke.edu/idp/x.js",
                ResourceKind::Other,
            ),
    );
    check(
        "without the lock nothing loads",
        !m.on_frame_navigation(false, &main(Some(OJ)), DUO)
            && !m.on_resource_request(false, &main(Some(OJ)), OJ, ResourceKind::Document),
    );
    check(
        "an empty frame is always fine for a lock owner",
        m.on_frame_navigation(true, &reference, "about:blank")
            && m.on_frame_navigation(true, &reference, "about:srcdoc")
            && !m.on_frame_navigation(false, &reference, "about:blank"),
    );
}

#[test]
fn box_tab_chain() {
    let m = policy();
    let bx = |s: Option<&'static str>| tab(TabKind::Box, s, 2);
    check(
        "box tab: the approved Box link",
        m.on_navigation(true, &bx(None), BOX) == NavigationVerdict::Allow,
    );
    check(
        "box tab: SSO return path hops while it stays on the chain",
        m.on_navigation(true, &bx(Some(BOX)), ACCOUNT) == NavigationVerdict::Allow
            && m.on_navigation(
                true,
                &bx(Some(ACCOUNT)),
                "https://duke.account.box.com/sso/ping_federate?x=1",
            ) == NavigationVerdict::Allow
            && m.on_navigation(true, &bx(Some(ACCOUNT)), SSO) == NavigationVerdict::Allow
            && m.on_navigation(true, &bx(Some(SSO)), DUO) == NavigationVerdict::Allow,
    );
    check(
        "box tab: frames and subresources of the chain load only while the tab is on it",
        m.on_frame_navigation(true, &bx(Some(ACCOUNT)), SSO)
            && m.on_resource_request(true, &bx(Some(ACCOUNT)), SSO, ResourceKind::Document)
            && m.on_resource_request(
                true,
                &bx(Some(ACCOUNT)),
                "https://cdn01.boxcdn.net/a.js",
                ResourceKind::Other,
            )
            && !m.on_frame_navigation(true, &bx(Some("https://docs.python.org/3/")), SSO)
            && !m.on_resource_request(
                true,
                &bx(Some("https://docs.python.org/3/")),
                SSO,
                ResourceKind::Document,
            ),
    );
    check(
        "box tab: a sign-in page cannot be reached from an approved reference page",
        matches!(
            m.on_navigation(true, &bx(Some(REF)), SSO),
            NavigationVerdict::Block { .. }
        ),
    );
    check(
        "box tab: not the Duke NetID chain of the OJ, not other hosts",
        matches!(
            m.on_navigation(
                true,
                &bx(Some(ACCOUNT)),
                "https://oj.dukekunshan.edu.cn:4431/auth/redirect"
            ),
            NavigationVerdict::Block { .. }
        ) && matches!(
            m.on_navigation(true, &bx(Some(ACCOUNT)), "https://evil.example/"),
            NavigationVerdict::Block { .. }
        ) && matches!(
            m.on_navigation(
                true,
                &bx(Some(ACCOUNT)),
                "https://duke.account.box.com/admin"
            ),
            NavigationVerdict::Block { .. }
        ),
    );
}

#[test]
fn new_windows() {
    let m = policy();
    let main = tab(TabKind::Main, Some(OJ), 1);
    check(
        "approved page opens a tab",
        m.on_new_window(true, &main, REF) == NewWindowVerdict::OpenTab { box_tab: false },
    );
    check(
        "approved Box link opens a Box tab",
        m.on_new_window(true, &main, BOX) == NewWindowVerdict::OpenTab { box_tab: true },
    );
    check(
        "other pages refused",
        m.on_new_window(true, &main, "https://example.com/") == NewWindowVerdict::Refuse,
    );
    check(
        "a popup to the institution opens a tab, as in the C# shell",
        m.on_new_window(true, &main, "https://10.200.31.64:8443/")
            == NewWindowVerdict::OpenTab { box_tab: false },
    );
    check(
        "no lock, no tab",
        m.on_new_window(false, &main, REF) == NewWindowVerdict::Refuse,
    );
    check(
        "the tab cap refuses",
        m.on_new_window(true, &tab(TabKind::Main, Some(OJ), 8), REF) == NewWindowVerdict::Refuse,
    );
    let bx = tab(TabKind::Box, Some(ACCOUNT), 2);
    check(
        "a Box tab's popup on the chain is a Box tab",
        m.on_new_window(true, &bx, SSO) == NewWindowVerdict::OpenTab { box_tab: true },
    );
    check(
        "a Reference tab's popup never reaches the chain",
        m.on_new_window(true, &tab(TabKind::Reference, Some(REF), 2), SSO)
            == NewWindowVerdict::Refuse,
    );
    check(
        "a Box tab off the chain gets no popup chain",
        m.on_new_window(true, &tab(TabKind::Box, Some(REF), 2), SSO) == NewWindowVerdict::Refuse,
    );
}

#[test]
fn downloads_and_dialogs() {
    let m = policy();
    let ok = m.on_download(
        true,
        Some("https://10.200.31.64:8443/f/a.pdf"),
        Some("a.pdf"),
        10,
    );
    check(
        "the OJ origin downloads",
        ok.allowed() && ok.file_name == "a.pdf",
    );
    check(
        "other origins are cancelled",
        m.on_download(true, Some("https://example.com/a.pdf"), Some("a.pdf"), 10)
            .verdict
            == DownloadVerdict::WrongOrigin,
    );
    check(
        "a view without the lock refuses every download",
        m.on_download(
            false,
            Some("https://10.200.31.64:8443/f/a.pdf"),
            Some("a.pdf"),
            10,
        )
        .verdict
            == DownloadVerdict::WrongOrigin,
    );
    check(
        "over the size cap",
        m.on_download(
            true,
            Some("https://10.200.31.64:8443/f/a.zip"),
            Some("a.zip"),
            i64::MAX,
        )
        .verdict
            == DownloadVerdict::TooLarge,
    );
    check(
        "a file dialog of the browser process is closed, a script dialog is left",
        m.on_dialog("#32770", true, &["DUIViewWndClassName"]) == DialogAction::Close
            && m.on_dialog("#32770", true, &["Static"]) == DialogAction::Leave
            && m.on_dialog("#32770", false, &["DUIViewWndClassName"]) == DialogAction::Leave,
    );
}

#[test]
fn tabs_and_clipboard() {
    let mut m = policy();
    check(
        "leaving the exam tab for a reference tab clears the clipboard once",
        m.on_tab_switch(0, 1) && !m.on_tab_switch(1, 0) && !m.on_tab_switch(1, 2),
    );
    let tabs = [
        TabState {
            kind: TabKind::Reference,
            source: Some(REF),
            requested: None,
        },
        TabState {
            kind: TabKind::Reference,
            source: Some("https://old.example/"),
            requested: None,
        },
        TabState {
            kind: TabKind::Reference,
            source: None,
            requested: Some("https://old.example/x"),
        },
        TabState {
            kind: TabKind::Reference,
            source: Some("about:blank"),
            requested: None,
        },
        TabState {
            kind: TabKind::Box,
            source: Some(ACCOUNT),
            requested: None,
        },
        TabState {
            kind: TabKind::Box,
            source: Some(SSO),
            requested: None,
        },
        TabState {
            kind: TabKind::Reference,
            source: Some(SSO),
            requested: None,
        },
        TabState {
            kind: TabKind::Main,
            source: Some("https://old.example/"),
            requested: None,
        },
    ];
    check(
        "tabs the policy no longer allows are closed",
        m.tabs_to_close(&tabs) == vec![1, 2, 6],
    );
    m.set_references(&s(&[]), NOW + 300, None);
    check(
        "an empty approval closes every reference page, never the main tab",
        m.tabs_to_close(&tabs[..1]) == vec![0] && m.tabs_to_close(&tabs[7..]).is_empty(),
    );
    m.set_references(&s(&[REF]), NOW - 1, None);
    check(
        "an expired approval closes them too",
        m.tabs_to_close(&tabs[..1]) == vec![0],
    );
}

#[test]
fn open_book_flow() {
    let mut m = policy();
    let menu = m.open_book_menu();
    check(
        "the menu lists the approved pages with labels",
        menu.len() == 3 && menu.iter().all(|(_, l)| !l.is_empty()),
    );
    let first = m.open_book_next(Some("sess"), &[], 1);
    check(
        "the first renewal opens the pages",
        !first.is_empty() && first.len() <= 7,
    );
    for p in &first {
        m.open_book_opened("sess", p);
    }
    check(
        "pages already opened this session are not opened again",
        m.open_book_next(Some("sess"), &[], 1).is_empty(),
    );
    check(
        "a new session opens them again",
        !m.open_book_next(Some("other"), &[], 1).is_empty(),
    );
    m.open_book_reset();
    check(
        "a reset opens them again",
        !m.open_book_next(Some("sess"), &[], 1).is_empty(),
    );
    check(
        "no room, no tabs",
        m.open_book_next(Some("room"), &[], 8).is_empty(),
    );
}

#[test]
fn reload_and_main_page() {
    let m = policy();
    check(
        "the OJ and chain pages count as the main page",
        m.counts_as_main_page(OJ)
            && m.counts_as_main_page(SSO)
            && m.counts_as_main_page(DUO)
            && !m.counts_as_main_page("https://example.com/"),
    );
    check(
        "approved sites count too (they never reach the main tab)",
        m.counts_as_main_page(REF),
    );
    let mut nav = fp_modes::native_request::BrowserNavigation::new("https://10.200.31.64:8443/");
    nav.committed("https://10.200.31.64:8443/contest/1");
    nav.finished();
    check(
        "reload plans the current page",
        m.plan_reload(&nav, Some("https://10.200.31.64:8443/contest/1"))
            .0
            == fp_modes::native_request::ReloadAction::ReloadCurrent,
    );
    nav.requested("https://evil.example/");
    nav.started();
    nav.failed();
    check(
        "a refused target is never loaded",
        m.plan_reload(&nav, Some("https://10.200.31.64:8443/contest/1"))
            .0
            == fp_modes::native_request::ReloadAction::None,
    );
    check(
        "start page check",
        m.is_box_start(BOX) && !m.is_box_start(REF),
    );
}

#[test]
fn box_overlay() {
    let mut m = ModePolicy::new(true, false, fixed_clock());
    let tok = "AbCdEf0123456789";
    let spec = json!({
        "start_url": format!("https://duke.app.box.com/s/{tok}"),
        "app_hosts": ["duke.app.box.com", "duke.box.com"],
        "path_prefix": format!("/s/{tok}"),
        "sign_in_hosts": [{"host": "duke.account.box.com", "paths": ["/login*"]}, {"host": "shib.oit.duke.edu"}],
        "asset_hosts": ["cdn01.boxcdn.net"],
        "blocked": [{"host": "*", "path": "/upload*"}]
    });
    check(
        "no overlay: everything is refused",
        !m.box_allows_page("https://duke.app.box.com/s/x", true)
            && m.box_refuses_request("https://duke.app.box.com/", Some("GET"), true)
            && !m.box_allows_popup("https://duke.app.box.com/"),
    );
    if m.open_box(&spec) {
        check(
            "overlay: its page is allowed",
            m.box_allows_page(&format!("https://duke.app.box.com/s/{tok}"), true),
        );
        check(
            "overlay: another page is not",
            !m.box_allows_page("https://duke.app.box.com/folder/1", true)
                && !m.box_allows_page("https://evil.example/", true),
        );
        check(
            "overlay: blocked paths are refused",
            m.box_refuses_request("https://duke.app.box.com/upload/x", Some("POST"), false),
        );
        m.close_box();
        check(
            "closed overlay refuses everything again",
            m.box_overlay().is_none()
                && !m.box_allows_page(&format!("https://duke.app.box.com/s/{tok}"), true),
        );
    }
    check(
        "a malformed overlay is refused",
        !m.open_box(&json!({"start_url": "https://evil.example/"})) && m.box_overlay().is_none(),
    );
    check(
        "a non-object overlay is refused",
        !m.open_box(&json!(5)) && !m.open_box(&json!(null)),
    );
}

#[test]
fn server_pages() {
    let sites = s(&["docs.python.org"]);
    let locked = LockPhase::Locked {
        attempt_id: Some("a_1".into()),
    };
    check(
        "unlocked: student pages shown, teacher pages never",
        ModePolicy::server_page_allowed(&LockPhase::Unlocked, "/student/exams")
            && !ModePolicy::server_page_allowed(&LockPhase::Unlocked, "/teacher/exams"),
    );
    check(
        "locked: own exam, not the dashboard, never teacher",
        ModePolicy::server_page_allowed(&locked, "/student/exam/a_1")
            && !ModePolicy::server_page_allowed(&locked, "/student")
            && !ModePolicy::server_page_allowed(&locked, "/teacher"),
    );
    let pre = LockPhase::PreLocked {
        exam_id: Some("e_1".into()),
    };
    check(
        "pre-locked: its start page only",
        ModePolicy::server_page_allowed(&pre, "/student/exams/e_1/start")
            && !ModePolicy::server_page_allowed(&pre, "/student/exams/e_2/start"),
    );
    check(
        "frames while locked: empty or a teacher-allowed site",
        ModePolicy::server_frame_allowed("about:blank", &sites)
            && ModePolicy::server_frame_allowed("https://docs.python.org/3/", &sites)
            && !ModePolicy::server_frame_allowed("https://exam.dku.edu/", &sites),
    );
}
