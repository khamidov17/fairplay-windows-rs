use crate::api::*;
use crate::testkit::Rig;

#[test]
fn unknown_views_are_refused() {
    let mut rig = Rig::new();
    let answer = rig
        .app
        .query(99, &Query::ExternalScheme { url: "x:".into() });
    assert_eq!(answer, Answer::Allow(false));
}

#[test]
fn diagnostic_commands_scrub_secrets_before_any_shell_or_harness_output() {
    let mut rig = Rig::new();
    rig.app.log("error", "failed https://student:credential@exam.test/private?token=secret token=supersecret C:\\Users\\Private Student\\AppData\\x");
    let output = rig.app.take_output();
    let text = output
        .commands
        .into_iter()
        .find_map(|command| match command {
            UiCommand::Log { text, .. } => Some(text),
            _ => None,
        })
        .unwrap();
    for secret in [
        "student",
        "credential",
        "private",
        "supersecret",
        "Private Student",
    ] {
        assert!(!text.contains(secret), "{text}");
    }
    assert!(text.contains("https://exam.test"));
    assert!(text.contains("%USERPROFILE%"));
}
