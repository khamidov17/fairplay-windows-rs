//! Command line of `FairPlay-Windows-Setup.exe` / `Uninstall.exe`.

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SetupArgs {
    /// No message boxes except errors.
    pub silent: bool,
    pub no_desktop_shortcut: bool,
    pub no_launch: bool,
    pub uninstall: bool,
    pub quiet: bool,
    pub repair: bool,
    /// Internal: the copy of Uninstall.exe in `%TEMP%` finishing the removal after the original exited.
    pub uninstall_finish: bool,
    pub wait_pid: u32,
    pub unknown: Vec<String>,
}

pub fn parse(args: &[String]) -> SetupArgs {
    let mut out = SetupArgs::default();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.to_ascii_lowercase().as_str() {
            "--silent" | "-s" | "/silent" | "/s" => out.silent = true,
            "--no-desktop-shortcut" => out.no_desktop_shortcut = true,
            "--no-launch" => out.no_launch = true,
            "--uninstall" => out.uninstall = true,
            "--quiet" => out.quiet = true,
            "--repair" => out.repair = true,
            "--uninstall-finish" => out.uninstall_finish = true,
            "--wait-pid" => match iter.next().and_then(|v| v.parse().ok()) {
                Some(pid) => out.wait_pid = pid,
                None => out.unknown.push(arg.clone()),
            },
            _ => out.unknown.push(arg.clone()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_flags_case_insensitively() {
        let p = parse(&a(&["--SILENT", "--no-desktop-shortcut", "--no-launch"]));
        assert!(p.silent && p.no_desktop_shortcut && p.no_launch && !p.uninstall);
        let p = parse(&a(&["--uninstall", "--quiet"]));
        assert!(p.uninstall && p.quiet);
        let p = parse(&a(&["--uninstall-finish", "--wait-pid", "99"]));
        assert!(p.uninstall_finish && p.wait_pid == 99);
        assert!(parse(&a(&["/S"])).silent);
    }

    #[test]
    fn unknown_and_broken_arguments_are_collected() {
        let p = parse(&a(&["--wait-pid", "x", "--weird"]));
        assert_eq!(p.unknown, ["--wait-pid", "--weird"]);
        assert_eq!(parse(&[]), SetupArgs::default());
    }
}
