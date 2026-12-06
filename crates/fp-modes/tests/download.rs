//! Port of DownloadPolicyTests.cs and the dialog test of NativeLockTests.cs.

mod common;
use common::{check, policy, s};
use fp_modes::dialog;
use fp_modes::download::*;
use std::collections::HashSet;

const OJ: &str = "https://10.200.31.64:8443/contest/1/file.pdf";

fn d(
    p: &fp_modes::university::UniversityPolicy,
    url: Option<&str>,
    name: &str,
    total: i64,
) -> DownloadDecision {
    decide(p, url, Some(name), total)
}

#[test]
fn origin_size_and_type() {
    let p = policy(true);
    check(
        "OJ origin allowed",
        d(&p, Some(OJ), "file.pdf", 1000).allowed(),
    );
    check(
        "unknown size allowed",
        d(&p, Some(OJ), "file.pdf", -1).allowed(),
    );
    check(
        "other host refused",
        d(&p, Some("https://example.com/file.pdf"), "file.pdf", 1000).verdict
            == DownloadVerdict::WrongOrigin,
    );
    check(
        "other port refused",
        d(&p, Some("https://10.200.31.64:9443/f.pdf"), "f.pdf", 1).verdict
            == DownloadVerdict::WrongOrigin,
    );
    check(
        "http downgrade refused",
        d(&p, Some("http://10.200.31.64:8443/f.pdf"), "f.pdf", 1).verdict
            == DownloadVerdict::WrongOrigin,
    );
    check(
        "lookalike host refused",
        d(
            &p,
            Some("https://10.200.31.64.evil.com:8443/f.pdf"),
            "f.pdf",
            1,
        )
        .verdict
            == DownloadVerdict::WrongOrigin,
    );
    check(
        "null url refused",
        d(&p, None, "f.pdf", 1).verdict == DownloadVerdict::WrongOrigin,
    );
    let mut assets = policy(true);
    assets.set_assets(Some(&s(&["https://cdn.example.org"])));
    check(
        "signed asset origin allowed",
        d(&assets, Some("https://cdn.example.org/a.zip"), "a.zip", 1).allowed(),
    );
    check(
        "asset origin not signed refused",
        !d(&p, Some("https://cdn.example.org/a.zip"), "a.zip", 1).allowed(),
    );
    for ext in ["exe", "msi", "bat", "js", "jar", "iso", "dll"] {
        check(
            &format!(".{ext} from the OJ is not refused by extension"),
            d(&p, Some(OJ), &format!("x.{ext}"), 1).allowed(),
        );
    }
    check(
        "an exe from another origin is still cancelled",
        d(&p, Some("https://example.com/x.exe"), "x.exe", 1).verdict
            == DownloadVerdict::WrongOrigin,
    );
    check(
        "pdf, zip, csv fine",
        ["a.pdf", "b.zip", "c.csv", "noext"]
            .iter()
            .all(|n| d(&p, Some(OJ), n, 1).allowed()),
    );
    check("the cap is 1 GB", MAX_BYTES == 1024 * 1024 * 1024);
    check(
        "size at the cap allowed",
        d(&p, Some(OJ), "a.zip", MAX_BYTES).allowed(),
    );
    check(
        "over the cap refused",
        d(&p, Some(OJ), "a.zip", MAX_BYTES + 1).verdict == DownloadVerdict::TooLarge,
    );
    check(
        "risky extension helper: every dot part counts",
        is_risky("a.exe")
            && is_risky("a.txt.exe")
            && is_risky("a.exe.")
            && is_risky("A.EXE")
            && !is_risky("a.exe.txt")
            && !is_risky("noext"),
    );
    check(
        "notices",
        notice(DownloadVerdict::WrongOrigin).contains("exam site")
            && notice(DownloadVerdict::TooLarge).contains("1 GB")
            && notice(DownloadVerdict::Allow).is_empty(),
    );
}

#[test]
fn names_and_folders() {
    let long = format!("{}.pdf", "a".repeat(500));
    check(
        "path parts removed",
        sanitize_name(Some(r"..\..\Windows\evil.txt")) == "evil.txt"
            && sanitize_name(Some("/etc/passwd")) == "passwd",
    );
    check(
        "forbidden characters replaced",
        sanitize_name(Some("a<b>c:d.txt")) == "a_b_c_d.txt",
    );
    check(
        "empty becomes download",
        sanitize_name(Some("")) == "download"
            && sanitize_name(None) == "download"
            && sanitize_name(Some("...")) == "download",
    );
    check(
        "reserved device names",
        sanitize_name(Some("CON.txt")) == "_CON.txt"
            && sanitize_name(Some("nul")) == "_nul"
            && sanitize_name(Some("com1.pdf")) == "_com1.pdf",
    );
    check(
        "length capped, extension kept",
        sanitize_name(Some(&long)).len() == MAX_NAME_LENGTH
            && sanitize_name(Some(&long)).ends_with(".pdf"),
    );
    check(
        "trailing dots and spaces trimmed",
        sanitize_name(Some("report.pdf. .")) == "report.pdf",
    );
    check(
        "control characters replaced",
        sanitize_name(Some("a\u{1}b.txt")) == "a_b.txt",
    );

    let taken: HashSet<String> = ["a.pdf", "a (1).pdf"]
        .iter()
        .map(|x| x.to_string())
        .collect();
    let exists = |n: &str| taken.contains(&n.to_lowercase());
    check(
        "unique: free name kept",
        unique_name("b.pdf", &exists) == "b.pdf",
    );
    check(
        "unique: counter added",
        unique_name("a.pdf", &exists) == "a (2).pdf",
    );
    check(
        "unique: no extension",
        unique_name("notes", &|n| n == "notes") == "notes (1)",
    );
    let all_taken = unique_name("a.pdf", &|_| true);
    check(
        "unique: when 9999 are taken a random tag still gives a new name",
        all_taken.starts_with("a (") && all_taken.ends_with(").pdf") && all_taken != "a (1).pdf",
    );

    let profile = r"C:\Users\s";
    let good = format!(r"{profile}\Downloads\{FOLDER_NAME}");
    check(
        "folder: plain folder is safe",
        folder_safe(&good, profile, &|_| false),
    );
    check(
        "folder: a junction on the folder or on Downloads is refused",
        !folder_safe(&good, profile, &|d| d == good)
            && !folder_safe(&good, profile, &|d| d == format!(r"{profile}\Downloads")),
    );
    check(
        "folder: any other location is refused",
        !folder_safe(
            &format!(r"{profile}\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Startup"),
            profile,
            &|_| false,
        ) && !folder_safe(&format!(r"{good}\sub"), profile, &|_| false)
            && !folder_safe(&format!(r"D:\x\Downloads\{FOLDER_NAME}"), profile, &|_| {
                false
            }),
    );
    check(
        "folder: case and slash spelling of the same folder is accepted",
        folder_safe(&good.to_lowercase().replace('\\', "/"), profile, &|_| false),
    );
    check(
        "name: safe names pass",
        ["a.pdf", "a (1).zip", "noext", "x.exe"]
            .iter()
            .all(|n| name_safe(Some(n))),
    );
    check(
        "name: stream, reserved, separator, dot and empty names refused",
        [
            "a.txt:evil.exe",
            "a:b",
            "CON",
            "nul.txt",
            "COM1.log",
            r"..\x",
            "a/b",
            ".hidden",
            "a.",
            "a ",
            "",
        ]
        .iter()
        .all(|n| !name_safe(Some(n)))
            && !name_safe(None),
    );
    check(
        "name: whatever sanitize_name returns is safe",
        ["a:b.exe", "CON", r"..\..\x.bat", "evil.txt:stream"]
            .iter()
            .all(|n| name_safe(Some(&sanitize_name(Some(n))))),
    );
}

#[test]
fn dialogs() {
    check(
        "only a file dialog of the browser process is closed, never a script dialog",
        dialog::should_close("#32770", true, &["DUIViewWndClassName", "Button"])
            && !dialog::should_close("#32770", true, &["Static", "Button"])
            && !dialog::should_close("#32770", false, &["DUIViewWndClassName"])
            && !dialog::should_close("Chrome_WidgetWin_1", true, &["DUIViewWndClassName"])
            && !dialog::should_close("#32770", true, &[]),
    );
}
