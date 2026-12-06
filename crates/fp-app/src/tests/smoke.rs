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
