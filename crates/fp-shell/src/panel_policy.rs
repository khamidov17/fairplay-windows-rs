use crate::ui::ViewKind;

pub fn owns_controls(kind: ViewKind) -> bool {
    matches!(kind, ViewKind::Box | ViewKind::Homework)
}

pub fn host_label(kind: ViewKind, address: &str) -> Option<String> {
    if !owns_controls(kind) {
        return None;
    }
    if address.len() > 16 * 1024 {
        return Some(String::new());
    }
    let host = url::Url::parse(address)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .and_then(|url| {
            url.host_str()
                .filter(|host| host.len() <= 253)
                .map(str::to_owned)
        })
        .unwrap_or_default();
    Some(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_panels_keep_their_close_controls_and_hide_underlying_exam_buttons() {
        for kind in [ViewKind::Box, ViewKind::Homework] {
            assert!(owns_controls(kind));
        }
        for kind in [
            ViewKind::Start,
            ViewKind::Site,
            ViewKind::ServerPage,
            ViewKind::ConnectExam,
            ViewKind::University,
            ViewKind::Canvas,
            ViewKind::GenericExam,
        ] {
            assert!(!owns_controls(kind));
        }
    }

    #[test]
    fn panel_label_shows_only_current_web_host_without_signin_secrets() {
        for kind in [ViewKind::Box, ViewKind::Homework] {
            assert_eq!(
                host_label(
                    kind,
                    "https://student:password@Adfs.Duke.edu:8443/login?ticket=secret#token"
                ),
                Some("adfs.duke.edu".into())
            );
            assert_eq!(
                host_label(kind, "https://duke.box.com/s/secret"),
                Some("duke.box.com".into())
            );
            for address in [
                "about:blank",
                "data:text/html,secret",
                "not a url",
                "file:///secret",
            ] {
                assert_eq!(host_label(kind, address), Some(String::new()));
            }
        }
        assert_eq!(
            host_label(ViewKind::Box, &format!("https://{}.test/", "a".repeat(254))),
            Some(String::new())
        );
        assert_eq!(
            host_label(ViewKind::Homework, &"x".repeat(16 * 1024 + 1)),
            Some(String::new())
        );
        assert_eq!(host_label(ViewKind::Site, "https://example.test/"), None);
    }
}
