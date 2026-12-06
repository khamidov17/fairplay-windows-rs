//! The `fairplay://` second-launch hand-over (LinkPipe.cs). The protocol is portable and tested here; the
//! named pipe itself is `pipe.rs` (Windows). A second launch with a `fairplay://open?url=...` argument sends
//! that one line to the running app over a per-user pipe and exits; the running app validates the address
//! again with the same rules before anything opens.

use fp_session::site_browser::route_scheme_args;
use url::Url;

pub const PIPE_PREFIX: &str = "FairPlay.Shell.Link.";
pub const MAX_LINE: usize = 4096;

/// The per-user pipe name; only characters a pipe name allows, so one user's name cannot reach another pipe.
pub fn pipe_name(user: &str) -> String {
    let cleaned: String = user
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    format!("{PIPE_PREFIX}{cleaned}")
}

pub fn pipe_path(user: &str) -> String {
    format!(r"\\.\pipe\{}", pipe_name(user))
}

/// The raw `fairplay:` argument of a launch whose address passes the link rules, else `None`.
pub fn link_argument(args: &[String]) -> Option<&String> {
    args.iter().find(|a| {
        a.get(..9)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("fairplay:"))
            && route_scheme_args(std::slice::from_ref(*a)).is_some()
    })
}

/// The web address a launch's arguments ask for.
pub fn target_of_args(args: &[String]) -> Option<Url> {
    route_scheme_args(args)
}

/// What goes over the pipe: the raw link and a newline.
pub fn frame(raw: &str) -> Vec<u8> {
    let mut out = raw.as_bytes().to_vec();
    out.push(b'\n');
    out
}

/// One received message: the first line, at most [`MAX_LINE`] bytes, that is a valid link; its target.
pub fn parse_message(bytes: &[u8]) -> Option<Url> {
    let line = bytes.split(|b| *b == b'\n').next()?;
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    if line.is_empty() || line.len() >= MAX_LINE {
        return None;
    }
    let text = std::str::from_utf8(line).ok()?;
    route_scheme_args(&[text.to_owned()])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn pipe_name_is_per_user_and_safe() {
        assert_eq!(pipe_name("alice"), "FairPlay.Shell.Link.alice");
        assert_eq!(pipe_path("alice"), r"\\.\pipe\FairPlay.Shell.Link.alice");
        assert_eq!(pipe_name(r"x\..\evil"), "FairPlay.Shell.Link.x_.._evil");
        assert!(pipe_name(&"a".repeat(500)).len() <= PIPE_PREFIX.len() + 64);
    }

    #[test]
    fn only_a_valid_open_link_is_handed_over() {
        let ok = "fairplay://open?url=https%3A%2F%2Fexam.example%2Fstart";
        let list = args(&["C:\\FairPlay.exe", ok]);
        assert_eq!(link_argument(&list).map(String::as_str), Some(ok));
        assert_eq!(
            target_of_args(&list).unwrap().as_str(),
            "https://exam.example/start"
        );
        for bad in [
            "fairplay://open?url=javascript%3Aalert(1)",
            "fairplay://open?url=file%3A%2F%2F%2Fc%3A%2Fx",
            "fairplay://run?url=https%3A%2F%2Fa.example%2F",
            "fairplay://open",
            "https://exam.example/",
        ] {
            assert!(link_argument(&args(&[bad])).is_none(), "{bad}");
        }
        assert!(link_argument(&args(&[])).is_none());
    }

    #[test]
    fn unicode_launch_arguments_are_rejected_without_panicking() {
        for prefix in ["界界界界", "12345678界", "ééééé", "fairplay界"] {
            assert!(link_argument(&args(&[prefix])).is_none());
        }
        let valid = "fairplay://open?url=https%3A%2F%2Fgood.example%2F";
        assert_eq!(
            link_argument(&args(&["12345678界", valid])).map(String::as_str),
            Some(valid)
        );
    }

    #[test]
    fn the_first_valid_link_wins_over_an_earlier_bad_one() {
        let list = args(&[
            "fairplay://open?url=ftp%3A%2F%2Fa.example",
            "fairplay://open?url=https%3A%2F%2Fgood.example%2F",
        ]);
        assert_eq!(
            target_of_args(&list).unwrap().host_str(),
            Some("good.example")
        );
    }

    #[test]
    fn a_received_message_is_one_bounded_valid_line() {
        let raw = "fairplay://open?url=https%3A%2F%2Fa.example%2F";
        assert!(parse_message(&frame(raw)).is_some());
        assert!(parse_message(format!("{raw}\r\n").as_bytes()).is_some());
        assert!(parse_message(raw.as_bytes()).is_some());
        assert!(parse_message(b"").is_none());
        assert!(parse_message(b"\n").is_none());
        assert!(parse_message(&[0xff, 0xfe, b'\n']).is_none());
        let long = format!(
            "fairplay://open?url=https%3A%2F%2Fa.example%2F{}",
            "a".repeat(MAX_LINE)
        );
        assert!(parse_message(long.as_bytes()).is_none());
        let two = format!("junk\n{raw}\n");
        assert!(
            parse_message(two.as_bytes()).is_none(),
            "only the first line counts"
        );
    }
}
