//! The HTML pages embedded in the exe (start screen, exit-code dialog) and the only messages they may send
//! back. The pages are static; the host fills them with `ExecuteScript(fpRender(..))`, always through JSON,
//! and the page writes text with `textContent`, so nothing the student or a website typed is ever HTML.

use fp_session::exit;
use fp_session::site_browser::{
    FREQUENT_HEADER, START_HONESTY, START_LINKS, StartLink, StartPageModel, StartStateKind,
    link_title,
};
use fp_session::top_sites::TopSite;
use serde_json::{Value, json};

pub const START_HTML: &str = include_str!("pages/start.html");
pub const EXIT_HTML: &str = include_str!("pages/exit.html");
pub const NOTICE_HTML: &str = include_str!("pages/notice.html");
pub const START_STATUS: &str =
    "Save your other work first. We\u{2019}ll check this PC before locking.";
pub const MAX_MESSAGE_BYTES: usize = 4096;
pub const MAX_SEARCH_CHARS: usize = 2048;

/// A JSON value as a JavaScript expression that cannot break out of a script.
pub fn js_literal(value: &Value) -> String {
    value
        .to_string()
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
        .replace('<', "\\u003c")
}

pub fn link_id(link: StartLink) -> &'static str {
    match link {
        StartLink::OpenExams => "open_exams",
        StartLink::CheckPc => "check_pc",
        StartLink::About => "about",
        StartLink::ContinueDkuOj => "continue_dku_oj",
        StartLink::TestDevice => "test_device",
    }
}

pub fn link_from_id(id: &str) -> Option<StartLink> {
    START_LINKS.iter().copied().find(|l| link_id(*l) == id)
}

/// Everything the start screen draws.
pub struct StartView<'a> {
    pub model: &'a StartPageModel,
    pub cards: &'a [TopSite],
    pub status: &'a str,
}

pub fn start_render_script(view: &StartView<'_>) -> String {
    let state = view.model.state();
    let kind = match state.kind {
        StartStateKind::Empty => "empty",
        StartStateKind::BadUrl => "bad_url",
        StartStateKind::Checking => "checking",
        StartStateKind::Notice => "notice",
    };
    let cards: Vec<Value> = view
        .cards
        .iter()
        .map(|c| json!({ "title": c.display_title(), "host": c.host }))
        .collect();
    let links: Vec<Value> = START_LINKS
        .iter()
        .filter(|l| !matches!(l, StartLink::ContinueDkuOj | StartLink::TestDevice))
        .map(|l| json!({ "id": link_id(*l), "title": link_title(*l) }))
        .collect();
    let model = json!({
        "placeholder": fp_session::site_browser::PLACEHOLDER,
        "busy": view.model.busy(),
        "state": { "kind": kind, "text": state.text },
        "frequent_header": FREQUENT_HEADER,
        "cards": cards,
        "links": links,
        "honesty": START_HONESTY,
        "compat": view.model.compat_notice(),
        "status": view.status,
    });
    format!("fpRender({})", js_literal(&model))
}

/// What the start page can say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartMsg {
    Ready,
    Search(String),
    Card(usize),
    Link(StartLink),
}

/// Parses one web message of the start page; anything else is refused.
pub fn parse_start_message(raw: &str) -> Option<StartMsg> {
    let v = parse_object(raw)?;
    match v.get("t")?.as_str()? {
        "ready" => Some(StartMsg::Ready),
        "search" => {
            let text = v.get("text")?.as_str()?;
            let text = text.trim();
            (!text.is_empty() && text.chars().count() <= MAX_SEARCH_CHARS)
                .then(|| StartMsg::Search(text.to_owned()))
        }
        "card" => {
            let i = v.get("i")?.as_u64()?;
            usize::try_from(i)
                .ok()
                .filter(|i| *i < fp_session::site_browser::FREQUENT_CARDS as usize)
                .map(StartMsg::Card)
        }
        "link" => link_from_id(v.get("id")?.as_str()?).map(StartMsg::Link),
        _ => None,
    }
}

fn parse_object(raw: &str) -> Option<Value> {
    if raw.len() > MAX_MESSAGE_BYTES {
        return None;
    }
    let v: Value = serde_json::from_str(raw).ok()?;
    v.is_object().then_some(v)
}

// ---------------------------------------------------------------- exit-code dialog

/// The invigilator exit (`ExitDialog`) and the emergency exit (`NativeLeaveDialog`) share one page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExitDialogModel {
    pub heading: String,
    pub body: String,
    pub length: usize,
    pub ok_label: String,
    pub status: Option<String>,
    pub allow_dev_code: bool,
}

pub const INVIGILATOR_HEADING: &str = "Invigilator exit";
pub const INVIGILATOR_BODY: &str = "Ask your invigilator or instructor for the exit code.";
pub const DEV_CODE_NOTE: &str = "  (Dev builds also accept 0000.)";
pub const EMERGENCY_HEADING: &str = "Emergency exit";

impl ExitDialogModel {
    /// Online: the server checks a 6-digit code; dev builds also accept 0000.
    pub fn online(dev: bool, status: Option<&str>) -> Self {
        let mut body = INVIGILATOR_BODY.to_owned();
        if dev {
            body.push_str(DEV_CODE_NOTE);
        }
        Self {
            heading: INVIGILATOR_HEADING.to_owned(),
            body,
            length: exit::ONLINE_LENGTH,
            ok_label: "Exit exam".to_owned(),
            status: status.map(str::to_owned),
            allow_dev_code: dev,
        }
    }

    /// Offline: the PC shows a code the teacher turns into an 8-digit answer.
    pub fn offline(pc_code: &str, status: Option<&str>) -> Self {
        Self {
            heading: INVIGILATOR_HEADING.to_owned(),
            body: format!(
                "PC code:  {pc_code}\n\nInvigilator: in the live room choose \"PC offline or stuck?\", pick this student, type the PC code and enter the 8-digit code here. Answers stay saved on this PC. This is logged."
            ),
            length: exit::OFFLINE_LENGTH,
            ok_label: "Exit exam".to_owned(),
            status: status.map(str::to_owned),
            allow_dev_code: false,
        }
    }

    /// The native lock: the lock code to read out and the professor's 6-digit code typed back.
    pub fn emergency(lock_code: &str, development: Option<&str>, reason: Option<&str>) -> Self {
        let mut body = format!(
            "Lock code:  {lock_code}\n\nRead this code to your instructor, then type the 6-digit exit code you get for it."
        );
        if let Some(dev) = development {
            body.push_str(&format!("\n\nDevelopment code: {dev}"));
        }
        Self {
            heading: EMERGENCY_HEADING.to_owned(),
            body,
            length: exit::ONLINE_LENGTH,
            ok_label: "Unlock".to_owned(),
            status: reason.map(str::to_owned),
            allow_dev_code: development.is_some(),
        }
    }
}

pub fn exit_init_script(model: &ExitDialogModel) -> String {
    let v = json!({
        "heading": model.heading,
        "body": model.body,
        "length": model.length,
        "ok_label": model.ok_label,
        "status": model.status,
        "dev": model.allow_dev_code,
    });
    format!("fpInit({})", js_literal(&v))
}

/// The answer to a submitted code, drawn into the page.
pub fn exit_result_script(outcome: &exit::ExitOutcome) -> String {
    let v = json!({
        "message": outcome.message,
        "go_offline": outcome.go_offline,
        "wait_seconds": outcome.wait_seconds.max(0),
    });
    format!("fpResult({})", js_literal(&v))
}

/// A plain message (`AppDialog.Notice`): "What this app does", the PC check result, an error.
pub fn notice_script(title: &str, message: &str, button: &str, danger: bool) -> String {
    let v = json!({ "title": title, "message": message, "button": button, "danger": danger });
    format!("fpNotice({})", js_literal(&v))
}

/// The text of "What this app does": every section, its title above its lines.
pub fn about_text() -> String {
    fp_session::site_browser::ABOUT_SECTIONS
        .iter()
        .map(|(title, lines)| format!("{title}\n{}", lines.join("\n")))
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeMsg {
    Ready,
    Close,
}

pub fn parse_notice_message(raw: &str) -> Option<NoticeMsg> {
    match parse_object(raw)?.get("t")?.as_str()? {
        "ready" => Some(NoticeMsg::Ready),
        "close" => Some(NoticeMsg::Close),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExitMsg {
    Ready,
    Submit(String),
    Offline,
    Cancel,
}

/// Parses one web message of the exit dialog. A code is checked again here, by the same rules the page
/// applies, before it goes anywhere.
pub fn parse_exit_message(raw: &str, model: &ExitDialogModel) -> Option<ExitMsg> {
    let v = parse_object(raw)?;
    match v.get("t")?.as_str()? {
        "ready" => Some(ExitMsg::Ready),
        "offline" => Some(ExitMsg::Offline),
        "cancel" => Some(ExitMsg::Cancel),
        "submit" => {
            let code = v.get("code")?.as_str()?;
            (exit::validate(Some(code), model.length, model.allow_dev_code) == exit::Problem::None)
                .then(|| ExitMsg::Submit(exit::normalize(Some(code))))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fp_session::top_sites::TopSite;

    fn site(title: Option<&str>, host: &str) -> TopSite {
        TopSite {
            host: host.to_owned(),
            title: title.map(str::to_owned),
            url: format!("https://{host}/"),
            count: 3,
            last_visit_ms: 1,
        }
    }

    #[test]
    fn start_page_has_one_search_bar_five_actions_and_the_c_sharp_wording() {
        assert_eq!(START_HTML.matches("<input").count(), 1);
        for text in [
            "Test my device",
            "Continue with DKU OJ",
            "Focus on your exam.",
            "Your familiar DKU website, inside FairPlay.",
            "A locked workspace during your exam",
            "Sign in with your usual DKU OJ account.",
            "Duke Kunshan University",
            "Your courses, assignments and exams.",
        ] {
            assert!(START_HTML.contains(text), "{text}");
        }
        let model = StartPageModel::new(None);
        let script = start_render_script(&StartView {
            model: &model,
            cards: &[],
            status: START_STATUS,
        });
        for text in [
            "Open my FairPlay exams",
            "Check this PC",
            "What this app does",
            "Search or enter website",
            "Frequently visited",
        ] {
            assert!(script.contains(text), "{text}");
        }
        assert!(
            !script.contains("Continue with DKU OJ") && !script.contains("Test my device"),
            "those two are fixed buttons, not quiet links"
        );
    }

    #[test]
    fn start_page_shows_at_most_the_cards_it_is_given_and_escapes_everything() {
        let model = StartPageModel::new(Some("Use a newer Windows"));
        let cards = [site(Some("</script><b>x</b>\u{2028}"), "a.example")];
        let script = start_render_script(&StartView {
            model: &model,
            cards: &cards,
            status: START_STATUS,
        });
        assert!(!script.contains("</script"));
        assert!(!script.contains('\u{2028}'));
        assert!(script.contains("Use a newer Windows"));
        assert!(START_HTML.contains("textContent"));
        assert!(!START_HTML.contains("innerHTML"));
    }

    #[test]
    fn busy_state_disables_search_and_cards() {
        let mut model = StartPageModel::new(None);
        model.begin_open();
        let script = start_render_script(&StartView {
            model: &model,
            cards: &[],
            status: "",
        });
        assert!(script.contains("\"busy\":true"));
        assert!(script.contains("\"kind\":\"checking\""));
    }

    #[test]
    fn start_messages_are_strict() {
        assert_eq!(
            parse_start_message(r#"{"t":"search","text":"  rust  "}"#),
            Some(StartMsg::Search("rust".into()))
        );
        assert_eq!(parse_start_message(r#"{"t":"search","text":"   "}"#), None);
        assert_eq!(
            parse_start_message(r#"{"t":"card","i":2}"#),
            Some(StartMsg::Card(2))
        );
        assert_eq!(parse_start_message(r#"{"t":"card","i":3}"#), None);
        assert_eq!(parse_start_message(r#"{"t":"card","i":-1}"#), None);
        assert_eq!(
            parse_start_message(r#"{"t":"link","id":"open_exams"}"#),
            Some(StartMsg::Link(StartLink::OpenExams))
        );
        assert_eq!(parse_start_message(r#"{"t":"link","id":"format_c"}"#), None);
        assert_eq!(parse_start_message("[1]"), None);
        assert_eq!(parse_start_message("not json"), None);
        assert_eq!(
            parse_start_message(&format!(
                r#"{{"t":"search","text":"{}"}}"#,
                "a".repeat(3000)
            )),
            None
        );
        assert_eq!(
            parse_start_message(r#"{"t":"ready"}"#),
            Some(StartMsg::Ready)
        );
    }

    #[test]
    fn every_link_id_round_trips() {
        for link in START_LINKS {
            assert_eq!(link_from_id(link_id(link)), Some(link));
        }
    }

    #[test]
    fn exit_dialog_wording_matches_the_c_sharp_dialogs() {
        let online = ExitDialogModel::online(false, None);
        assert_eq!(online.heading, "Invigilator exit");
        assert_eq!(
            online.body,
            "Ask your invigilator or instructor for the exit code."
        );
        assert_eq!(online.length, 6);
        let dev = ExitDialogModel::online(true, None);
        assert!(dev.body.ends_with("(Dev builds also accept 0000.)"));
        let offline = ExitDialogModel::offline("ABCD1234", None);
        assert!(
            offline
                .body
                .starts_with("PC code:  ABCD1234\n\nInvigilator: in the live room")
        );
        assert_eq!(offline.length, 8);
        let emergency = ExitDialogModel::emergency("123 456", None, Some("reason"));
        assert_eq!(emergency.heading, "Emergency exit");
        assert_eq!(emergency.ok_label, "Unlock");
        assert!(EXIT_HTML.contains("Use the offline code"));
        assert!(EXIT_HTML.contains("Cancel"));
    }

    #[test]
    fn exit_messages_validate_the_code_before_it_goes_anywhere() {
        let online = ExitDialogModel::online(false, None);
        assert_eq!(
            parse_exit_message(r#"{"t":"submit","code":"123456"}"#, &online),
            Some(ExitMsg::Submit("123456".into()))
        );
        assert_eq!(
            parse_exit_message(r#"{"t":"submit","code":"12345"}"#, &online),
            None
        );
        assert_eq!(
            parse_exit_message(r#"{"t":"submit","code":"12345a"}"#, &online),
            None
        );
        assert_eq!(
            parse_exit_message(r#"{"t":"submit","code":"0000"}"#, &online),
            None
        );
        let dev = ExitDialogModel::online(true, None);
        assert_eq!(
            parse_exit_message(r#"{"t":"submit","code":"0000"}"#, &dev),
            Some(ExitMsg::Submit("0000".into()))
        );
        assert_eq!(
            parse_exit_message(r#"{"t":"offline"}"#, &online),
            Some(ExitMsg::Offline)
        );
        assert_eq!(
            parse_exit_message(r#"{"t":"cancel"}"#, &online),
            Some(ExitMsg::Cancel)
        );
        assert_eq!(parse_exit_message(r#"{"t":"unlock"}"#, &online), None);
    }

    #[test]
    fn about_dialog_lists_all_four_sections() {
        let text = about_text();
        for title in [
            "What runs on this PC",
            "What it can see",
            "What it leaves behind",
            "What it cannot do",
        ] {
            assert!(text.contains(title), "{title}");
        }
        assert!(notice_script("What this app does", &text, "OK", false).starts_with("fpNotice("));
        assert_eq!(
            parse_notice_message(r#"{"t":"close"}"#),
            Some(NoticeMsg::Close)
        );
        assert_eq!(parse_notice_message(r#"{"t":"x"}"#), None);
    }

    #[test]
    fn exit_result_script_carries_the_wait_and_the_offline_switch() {
        let out = exit::ExitOutcome {
            unlocked: false,
            message: Some("Wrong code".into()),
            wait_seconds: 300,
            go_offline: true,
        };
        let script = exit_result_script(&out);
        assert!(script.starts_with("fpResult("));
        assert!(script.contains("\"wait_seconds\":300"));
        assert!(script.contains("\"go_offline\":true"));
    }
}
