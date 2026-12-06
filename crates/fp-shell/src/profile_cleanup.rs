pub(crate) const SWEEP_BATCH: usize = 64;

pub(crate) fn sweep_batch(names: &[String], cursor: Option<&str>) -> Vec<String> {
    let start = cursor.map_or(0, |cursor| {
        names.partition_point(|name| name.as_str() <= cursor)
    });
    names[start..]
        .iter()
        .chain(&names[..start])
        .take(SWEEP_BATCH)
        .cloned()
        .collect()
}

#[derive(Clone, Copy)]
pub(crate) enum LegacyKind {
    CSharp,
    Rust,
}

impl LegacyKind {
    pub(crate) fn owns(self, name: &str) -> bool {
        match self {
            Self::CSharp => [
                "box-webview",
                "homework-webview",
                "site-webview",
                "exam-webview",
            ]
            .iter()
            .any(|prefix| {
                name == *prefix
                    || name
                        .strip_prefix(prefix)
                        .and_then(|suffix| suffix.strip_prefix('-'))
                        .is_some_and(|guid| {
                            guid.len() == 32 && guid.bytes().all(|c| c.is_ascii_hexdigit())
                        })
            }),
            Self::Rust => name.strip_prefix("profile-").is_some_and(|guid| {
                guid.len() == 36
                    && guid.bytes().enumerate().all(|(index, c)| {
                        if [8, 13, 18, 23].contains(&index) {
                            c == b'-'
                        } else {
                            c.is_ascii_hexdigit()
                        }
                    })
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sweep_rotates_past_failed_prefix_without_duplicates_or_unbounded_work() {
        let names: Vec<_> = (0..130)
            .map(|index| format!("profile-{index:04}"))
            .collect();
        let first = sweep_batch(&names, None);
        assert_eq!(first, names[..64]);
        let second = sweep_batch(&names, first.last().map(String::as_str));
        assert_eq!(second, names[64..128]);
        let third = sweep_batch(&names, second.last().map(String::as_str));
        assert_eq!(third, [&names[128..], &names[..62]].concat());
        let all: std::collections::BTreeSet<_> =
            first.iter().chain(&second).chain(&third).collect();
        assert_eq!(all.len(), names.len());
        assert_eq!(third.len(), SWEEP_BATCH);
    }

    #[test]
    fn sweep_handles_retired_cursor_empty_names_and_wrap_without_repeating_entries() {
        let names: Vec<_> = ["a", "c", "e"].into_iter().map(str::to_owned).collect();
        assert_eq!(sweep_batch(&names, Some("b")), ["c", "e", "a"]);
        assert_eq!(sweep_batch(&names, Some("c")), ["e", "a", "c"]);
        assert_eq!(sweep_batch(&names, Some("z")), names);
        assert_eq!(sweep_batch(&names, Some("0")), names);
        assert!(sweep_batch(&[], Some("c")).is_empty());
    }

    #[test]
    fn legacy_csharp_recognizes_only_known_private_folder_forms() {
        for prefix in [
            "box-webview",
            "homework-webview",
            "site-webview",
            "exam-webview",
        ] {
            assert!(LegacyKind::CSharp.owns(prefix));
            assert!(LegacyKind::CSharp.owns(&format!("{prefix}-0123456789abcdef0123456789ABCDEF")));
            for suffix in [
                "-",
                "-old",
                ".bak",
                "-../webview",
                "-0123456789abcdef0123456789ABCDE",
                "-0123456789abcdef0123456789ABCDEFG",
                "-0123456789abcdef0123456789ABCDEF ",
            ] {
                assert!(!LegacyKind::CSharp.owns(&format!("{prefix}{suffix}")));
            }
        }
        for name in [
            "webview",
            "Default",
            "Profiles",
            "WEBVIEW",
            "box-webview/child",
            "box-webview-0123456789abcdef0123456789ABCDEF\\child",
            "box-webview-0123456789abcdef0123456789ABCDEF:stream",
        ] {
            assert!(!LegacyKind::CSharp.owns(name));
        }
    }

    #[test]
    fn preledger_rust_cleanup_is_scoped_to_complete_random_environment_names() {
        assert!(LegacyKind::Rust.owns("profile-12345678-1234-1234-1234-123456789abc"));
        assert!(LegacyKind::Rust.owns("profile-ABCDEF01-2345-6789-ABCD-EF0123456789"));
        for name in [
            "Default",
            "webview",
            "profile",
            "profile-",
            "profile-12345678123412341234123456789abc",
            "profile-12345678-1234-1234-1234-123456789abc.bak",
            "profile-12345678-1234-1234-1234-123456789abc ",
            "profile-12345678-1234-1234-1234-123456789abc/child",
            "profile-12345678-1234-1234-1234-12345678😀",
            "profile-12345678-1234-1234-1234-123456789abz",
            "fpv1",
            "fpv1-12345678-1234-1234-1234-123456789abc-2",
        ] {
            assert!(!LegacyKind::Rust.owns(name));
        }
    }
}
