use fp_core::connect::urls::fairplay_link_target;

#[test]
fn custom_scheme_host_is_case_insensitive_like_mac() {
    let target =
        fairplay_link_target("FAIRPLAY://OPEN?url=https%3A%2F%2Fexam.example%2Fquiz%3Fid%3D7");
    assert_eq!(
        target.as_ref().map(|u| u.as_str()),
        Some("https://exam.example/quiz?id=7")
    );
}

#[test]
fn custom_scheme_query_is_not_form_urlencoded() {
    let target =
        fairplay_link_target("fairplay://open?url=https%3A%2F%2Fexam.example%2Fquiz%3Ftoken%3Da+b");
    assert_eq!(
        target.as_ref().map(|u| u.as_str()),
        Some("https://exam.example/quiz?token=a+b")
    );
}

#[test]
fn saml_forms_use_authoritative_frame_origin_even_for_about_blank() {
    use fp_core::connect::scope::{
        ExamSiteScope, NavigationAction, NavigationKind, SignInScope, Verdict,
    };
    use url::Url;

    let exam = Url::parse("https://exam.example/quiz").unwrap();
    let blank = Url::parse("about:blank").unwrap();
    let idp = Url::parse("https://login.university.example/saml").unwrap();
    let mut scope = SignInScope::new(ExamSiteScope::new(exam.clone(), &[]).unwrap());
    assert_eq!(
        scope.decide(&NavigationAction {
            url: &idp,
            main_frame: true,
            kind: NavigationKind::Form,
            navigation_id: None,
            source: Some(&blank),
            source_origin: Some(exam.origin()),
            method: "POST",
        }),
        Verdict::Allow
    );
}

#[test]
fn opaque_frame_origin_cannot_borrow_top_page_saml_authority() {
    use fp_core::connect::scope::{
        BlockReason, ExamSiteScope, NavigationAction, NavigationKind, SignInScope, Verdict,
    };
    use url::Url;

    let exam = Url::parse("https://exam.example/quiz").unwrap();
    let idp = Url::parse("https://attacker.example/form").unwrap();
    let opaque = Url::parse("data:text/html,untrusted").unwrap().origin();
    let mut scope = SignInScope::new(ExamSiteScope::new(exam.clone(), &[]).unwrap());
    assert_eq!(
        scope.decide(&NavigationAction {
            url: &idp,
            main_frame: true,
            kind: NavigationKind::Form,
            navigation_id: None,
            source: Some(&exam),
            source_origin: Some(opaque),
            method: "POST",
        }),
        Verdict::Block(BlockReason::ThirdSiteForm)
    );
}
