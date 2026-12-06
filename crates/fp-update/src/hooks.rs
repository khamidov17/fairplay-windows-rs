//! Velopack's install hooks. A C# install updates into this app through the server's feed; Velopack's `Update.exe`
//! then starts `FairPlay.Shell.exe --veloapp-updated <version>` (and `--veloapp-uninstall` when the student removes
//! the app from Windows Settings). Velopack waits only about 30 s for the hook, so a hook does its work and exits.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hook {
    Install(String),
    Updated(String),
    Obsolete(String),
    Uninstall(String),
}

/// The hook named by the arguments (without the program name), if any. Anything else is a normal start.
pub fn parse(args: &[String]) -> Option<Hook> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let make: fn(String) -> Hook = match arg.as_str() {
            "--veloapp-install" => Hook::Install,
            "--veloapp-updated" => Hook::Updated,
            "--veloapp-obsolete" => Hook::Obsolete,
            "--veloapp-uninstall" => Hook::Uninstall,
            _ => continue,
        };
        let version = iter.next()?;
        if version.len() > 64
            || !version
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
        {
            return None;
        }
        return Some(make(version.clone()));
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookWork {
    /// Register the URL protocol, the shortcuts, record the migration.
    Register,
    Unregister,
    Nothing,
}

pub fn work(hook: &Hook) -> HookWork {
    match hook {
        Hook::Install(_) | Hook::Updated(_) => HookWork::Register,
        Hook::Uninstall(_) => HookWork::Unregister,
        Hook::Obsolete(_) => HookWork::Nothing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_the_four_hooks() {
        assert_eq!(
            parse(&a(&["--veloapp-updated", "0.9.0"])),
            Some(Hook::Updated("0.9.0".into()))
        );
        assert_eq!(
            parse(&a(&["--veloapp-install", "1.0.0-beta.1"])),
            Some(Hook::Install("1.0.0-beta.1".into()))
        );
        assert_eq!(
            parse(&a(&["--veloapp-obsolete", "0.8.7"])),
            Some(Hook::Obsolete("0.8.7".into()))
        );
        assert_eq!(
            parse(&a(&["--veloapp-uninstall", "0.9.0"])),
            Some(Hook::Uninstall("0.9.0".into()))
        );
    }

    #[test]
    fn normal_starts_and_bad_versions_are_not_hooks() {
        assert_eq!(parse(&a(&[])), None);
        assert_eq!(parse(&a(&["fairplay://join?x=1"])), None);
        assert_eq!(parse(&a(&["--veloapp-updated"])), None);
        assert_eq!(parse(&a(&["--veloapp-updated", "1.0; calc"])), None);
        assert_eq!(parse(&a(&["--veloapp-updated", &"1".repeat(65)])), None);
    }

    #[test]
    fn work_per_hook() {
        assert_eq!(work(&Hook::Updated("1".into())), HookWork::Register);
        assert_eq!(work(&Hook::Install("1".into())), HookWork::Register);
        assert_eq!(work(&Hook::Uninstall("1".into())), HookWork::Unregister);
        assert_eq!(work(&Hook::Obsolete("1".into())), HookWork::Nothing);
    }
}
