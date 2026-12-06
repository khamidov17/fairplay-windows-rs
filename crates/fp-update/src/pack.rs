//! Packaging (`fp-pack`): the portable zip, the setup payload and setup exe, the size budget and the hash report.
//! `packaging/build.ps1` builds the release exes, runs `vpk pack` for the Velopack-format feed (the migration path of
//! C# installs and the update feed of this app), then calls `fp-pack` to assemble and measure everything.

use crate::error::{Result, UpdateError};
use crate::paths::MAIN_EXE;
use crate::payload::{self, BOOTSTRAPPER_ENTRY, INFO_FILE};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use zip::write::SimpleFileOptions;

pub const SETUP_NAME: &str = "FairPlay-Windows-Setup.exe";
pub const ZIP_NAME: &str = "FairPlay-Windows.zip";
/// The download target: the whole Setup must stay under this.
pub const BUDGET_BYTES: u64 = 20_000_000;

fn options() -> SimpleFileOptions {
    // fixed timestamp (1980) so the same inputs give the same bytes
    SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .compression_level(Some(9))
        .last_modified_time(zip::DateTime::default())
        .unix_permissions(0o644)
}

fn zerr(_: zip::result::ZipError) -> UpdateError {
    UpdateError::Install("zip write failed")
}

fn files_of(dir: &Path) -> Result<Vec<(String, PathBuf)>> {
    fn walk(dir: &Path, base: &Path, out: &mut Vec<(String, PathBuf)>, depth: u32) -> Result<()> {
        if depth > 10 {
            return Err(UpdateError::Install("folder is nested too deep"));
        }
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                return Err(UpdateError::Install("links are not packaged"));
            }
            let path = entry.path();
            if kind.is_dir() {
                walk(&path, base, out, depth + 1)?;
            } else if kind.is_file() {
                let relative = path
                    .strip_prefix(base)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                if crate::extract::clean_relative_path(&relative).is_none() {
                    return Err(UpdateError::Install(
                        "a file name is not allowed in a package",
                    ));
                }
                out.push((relative, path));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out, 0)?;
    out.sort();
    if !out.iter().any(|(n, _)| n == MAIN_EXE) {
        return Err(UpdateError::Install(
            "the app folder has no FairPlay.Shell.exe",
        ));
    }
    Ok(out)
}

fn add_files<W: Write + std::io::Seek>(
    zip: &mut zip::ZipWriter<W>,
    prefix: &str,
    files: &[(String, PathBuf)],
) -> Result<()> {
    for (name, path) in files {
        zip.start_file(format!("{prefix}{name}"), options())
            .map_err(zerr)?;
        let mut file = fs::File::open(path)?;
        std::io::copy(&mut file, zip)?;
    }
    Ok(())
}

/// The portable zip: the app folder's files at the root (extract, run `FairPlay.Shell.exe`).
pub fn portable_zip(app_dir: &Path) -> Result<Vec<u8>> {
    let files = files_of(app_dir)?;
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    add_files(&mut zip, "", &files)?;
    Ok(zip.finish().map_err(zerr)?.into_inner())
}

/// The setup payload: `payload.json`, `app/...`, `webview2/MicrosoftEdgeWebview2Setup.exe`.
pub fn setup_payload(
    app_dir: &Path,
    version: &str,
    bootstrapper: Option<&[u8]>,
) -> Result<Vec<u8>> {
    let files = files_of(app_dir)?;
    let info = payload::Info {
        version: version.to_owned(),
        bootstrapper_sha256: bootstrapper.map(|b| hex::encode(Sha256::digest(b))),
    };
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file(INFO_FILE, options()).map_err(zerr)?;
    zip.write_all(
        serde_json::to_string(&info)
            .map_err(|_| UpdateError::Install("payload.json"))?
            .as_bytes(),
    )?;
    add_files(&mut zip, "app/", &files)?;
    if let Some(bytes) = bootstrapper {
        zip.start_file(BOOTSTRAPPER_ENTRY, options())
            .map_err(zerr)?;
        zip.write_all(bytes)?;
    }
    Ok(zip.finish().map_err(zerr)?.into_inner())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifact {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

pub fn artifact(path: &Path, served_as: &str) -> Result<Artifact> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let size = std::io::copy(&mut file, &mut hasher)?;
    Ok(Artifact {
        name: served_as.to_owned(),
        size,
        sha256: hex::encode(hasher.finalize()),
    })
}

/// `<sha256>  <name>` lines, the format of `SHA256SUMS.txt` that the server's app-files folder reads.
pub fn sums_text(artifacts: &[Artifact]) -> String {
    artifacts
        .iter()
        .map(|a| format!("{}  {}\n", a.sha256, a.name))
        .collect()
}

/// The environment values the server operator sets so `/api/app/update` names this release.
pub fn server_env(version: &str, artifacts: &[Artifact]) -> Value {
    let mut packages = serde_json::Map::new();
    for a in artifacts.iter().filter(|a| a.name.ends_with("-full.nupkg")) {
        packages.insert(a.name.clone(), json!(a.sha256));
    }
    let setup = artifacts.iter().find(|a| a.name == SETUP_NAME);
    json!({
        "FAIRPLAY_LATEST_APP_VERSION_WINDOWS": version,
        "FAIRPLAY_APP_UPDATE_URL_WINDOWS": "/app/windows/",
        "FAIRPLAY_APP_UPDATE_SETUP_URL_WINDOWS": format!("/app/windows/{SETUP_NAME}"),
        "FAIRPLAY_APP_UPDATE_SHA256_WINDOWS": setup.map(|a| a.sha256.clone()),
        "FAIRPLAY_APP_UPDATE_PACKAGES_WINDOWS": Value::Object(packages),
    })
}

fn within_download_budget(artifacts: &[Artifact], budget: u64) -> bool {
    artifacts.iter().any(|a| a.name == SETUP_NAME && a.size > 0)
        && artifacts
            .iter()
            .filter(|a| {
                a.name == SETUP_NAME || a.name == ZIP_NAME || a.name.ends_with("-full.nupkg")
            })
            .all(|a| a.size > 0 && a.size < budget)
}

pub fn report(version: &str, artifacts: &[Artifact], budget: u64) -> Value {
    let setup = artifacts
        .iter()
        .find(|a| a.name == SETUP_NAME)
        .map_or(0, |a| a.size);
    json!({
        "version": version,
        "budget_bytes": budget,
        "budget_exclusive": true,
        "setup_bytes": setup,
        "within_budget": within_download_budget(artifacts, budget),
        "files": artifacts.iter().map(|a| json!({
            "name": a.name,
            "bytes": a.size,
            "mib": (a.size as f64 / 1_048_576.0 * 100.0).round() / 100.0,
            "sha256": a.sha256,
        })).collect::<Vec<_>>(),
    })
}

pub struct PackArgs {
    pub app_dir: PathBuf,
    pub version: String,
    pub stub: PathBuf,
    pub out: PathBuf,
    pub bootstrapper: Option<PathBuf>,
    pub velopack_dir: Option<PathBuf>,
    pub budget: u64,
}

pub fn parse_args(args: &[String]) -> std::result::Result<PackArgs, String> {
    let mut app_dir = None;
    let mut version = None;
    let mut stub = None;
    let mut out = None;
    let mut bootstrapper = None;
    let mut velopack_dir = None;
    let mut budget = BUDGET_BYTES;
    let mut iter = args.iter();
    while let Some(flag) = iter.next() {
        let mut value = || {
            iter.next()
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match flag.as_str() {
            "--app-dir" => app_dir = Some(PathBuf::from(value()?)),
            "--version" => version = Some(value()?),
            "--stub" => stub = Some(PathBuf::from(value()?)),
            "--out" => out = Some(PathBuf::from(value()?)),
            "--bootstrapper" => bootstrapper = Some(PathBuf::from(value()?)),
            "--velopack-dir" => velopack_dir = Some(PathBuf::from(value()?)),
            "--budget-bytes" => {
                budget = value()?
                    .parse()
                    .map_err(|_| "bad --budget-bytes".to_owned())?
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    if budget == 0 {
        return Err("--budget-bytes must be positive".into());
    }
    let version = version.ok_or("--version is required")?;
    if !fp_core::update::is_newer(&version, "0.0.0") {
        return Err(format!(
            "{version} is not a valid version (X.Y.Z or X.Y.Z.W)"
        ));
    }
    Ok(PackArgs {
        app_dir: app_dir.ok_or("--app-dir is required")?,
        version,
        stub: stub.ok_or("--stub is required")?,
        out: out.ok_or("--out is required")?,
        bootstrapper,
        velopack_dir,
        budget,
    })
}

pub struct Packed {
    pub artifacts: Vec<Artifact>,
    pub within_budget: bool,
}

/// Build `FairPlay-Windows.zip`, `FairPlay-Windows-Setup.exe`, `SHA256SUMS.txt`, `package-report.json` and
/// `server-env.json` in `args.out`; with `--velopack-dir`, the feed files are measured and listed too.
pub fn run(args: &PackArgs) -> Result<Packed> {
    fs::create_dir_all(&args.out)?;
    let stub = fs::read(&args.stub)?;
    if payload::read_split(&mut Cursor::new(&stub)).is_ok() {
        return Err(UpdateError::Install("the stub already carries a payload"));
    }
    let bootstrapper = args.bootstrapper.as_ref().map(fs::read).transpose()?;
    let zip_path = args.out.join(ZIP_NAME);
    fs::write(&zip_path, portable_zip(&args.app_dir)?)?;
    let payload_bytes = setup_payload(&args.app_dir, &args.version, bootstrapper.as_deref())?;
    let setup_path = args.out.join(SETUP_NAME);
    fs::write(&setup_path, payload::append(&stub, &payload_bytes))?;
    let mut artifacts = vec![
        artifact(&setup_path, SETUP_NAME)?,
        artifact(&zip_path, ZIP_NAME)?,
    ];
    if let Some(dir) = &args.velopack_dir {
        let package = format!("FairPlay.Exam-{}-full.nupkg", args.version);
        for name in [package.as_str(), "releases.win.json"] {
            let path = dir.join(name);
            if !path.is_file() {
                return Err(UpdateError::Install(
                    "the Velopack folder lacks the full package or releases.win.json",
                ));
            }
            artifacts.push(artifact(&path, name)?);
        }
    }
    fs::write(args.out.join("SHA256SUMS.txt"), sums_text(&artifacts))?;
    let within_budget = within_download_budget(&artifacts, args.budget);
    fs::write(
        args.out.join("package-report.json"),
        serde_json::to_vec_pretty(&report(&args.version, &artifacts, args.budget))
            .map_err(|_| UpdateError::Install("report"))?,
    )?;
    fs::write(
        args.out.join("server-env.json"),
        serde_json::to_vec_pretty(&server_env(&args.version, &artifacts))
            .map_err(|_| UpdateError::Install("env"))?,
    )?;
    Ok(Packed {
        artifacts,
        within_budget,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::{Expected, Source, extract, verify_tree};
    use crate::testutil::TempDir;
    use std::io::Read;

    fn app(dir: &Path) {
        fs::create_dir_all(dir.join("app-assets")).unwrap();
        fs::write(dir.join("FairPlay.Shell.exe"), vec![b'M'; 50_000]).unwrap();
        fs::write(dir.join("FairPlay.Watchdog.exe"), b"dog").unwrap();
        fs::write(dir.join("app-assets").join("manifest.json"), b"{}").unwrap();
    }

    fn args(t: &TempDir, src: &Path, stub: &Path) -> PackArgs {
        PackArgs {
            app_dir: src.to_path_buf(),
            version: "0.9.0".into(),
            stub: stub.to_path_buf(),
            out: t.path().join("out"),
            bootstrapper: None,
            velopack_dir: None,
            budget: BUDGET_BYTES,
        }
    }

    #[test]
    fn portable_zip_has_the_app_at_its_root() {
        let t = TempDir::new("pk1");
        app(t.path());
        let bytes = portable_zip(t.path()).unwrap();
        let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let mut names: Vec<_> = zip.file_names().map(str::to_owned).collect();
        names.sort();
        assert_eq!(
            names,
            [
                "FairPlay.Shell.exe",
                "FairPlay.Watchdog.exe",
                "app-assets/manifest.json"
            ]
        );
        let mut got = Vec::new();
        zip.by_name("FairPlay.Watchdog.exe")
            .unwrap()
            .read_to_end(&mut got)
            .unwrap();
        assert_eq!(got, b"dog");
    }

    #[test]
    fn the_same_input_gives_the_same_bytes() {
        let t = TempDir::new("pk2");
        app(t.path());
        assert_eq!(
            portable_zip(t.path()).unwrap(),
            portable_zip(t.path()).unwrap()
        );
    }

    #[test]
    fn payload_round_trips_through_the_installer_extractor() {
        let t = TempDir::new("pk3");
        let src = t.path().join("src");
        app(&src);
        let payload = setup_payload(&src, "0.9.0", Some(b"BOOT")).unwrap();
        let info = payload::read_info(&payload).unwrap();
        assert_eq!(info.version, "0.9.0");
        assert_eq!(payload::read_bootstrapper(&payload).unwrap(), b"BOOT");
        let out = t.path().join("out");
        let m = extract(
            Cursor::new(&payload),
            Source::Payload,
            &Expected {
                version: "0.9.0",
                main_exe: MAIN_EXE,
            },
            &out,
        )
        .unwrap();
        verify_tree(&out, &m).unwrap();
        assert_eq!(
            fs::read(out.join("FairPlay.Shell.exe")).unwrap().len(),
            50_000
        );
    }

    #[test]
    fn refuses_a_folder_without_the_main_exe_or_with_odd_names() {
        let t = TempDir::new("pk4");
        fs::write(t.path().join("other.exe"), b"x").unwrap();
        assert!(portable_zip(t.path()).is_err());
        let u = TempDir::new("pk5");
        app(u.path());
        fs::write(u.path().join("con.txt"), b"x").unwrap();
        assert!(portable_zip(u.path()).is_err());
    }

    #[test]
    fn full_run_writes_sums_report_and_server_env_and_checks_the_budget() {
        let t = TempDir::new("pk6");
        let src = t.path().join("src");
        app(&src);
        let stub = t.path().join("stub.exe");
        fs::write(&stub, b"MZ stub").unwrap();
        let velo = t.path().join("velo");
        fs::create_dir_all(&velo).unwrap();
        fs::write(velo.join("FairPlay.Exam-0.9.0-full.nupkg"), b"nupkg").unwrap();
        fs::write(velo.join("releases.win.json"), b"{}").unwrap();
        let mut a = args(&t, &src, &stub);
        a.velopack_dir = Some(velo.clone());
        let packed = run(&a).unwrap();
        assert!(packed.within_budget);
        let names: Vec<_> = packed.artifacts.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(
            names,
            [
                SETUP_NAME,
                ZIP_NAME,
                "FairPlay.Exam-0.9.0-full.nupkg",
                "releases.win.json"
            ]
        );
        let sums = fs::read_to_string(a.out.join("SHA256SUMS.txt")).unwrap();
        for x in &packed.artifacts {
            assert!(sums.contains(&format!("{}  {}\n", x.sha256, x.name)));
            let path = if x.name.ends_with(".nupkg") || x.name.ends_with(".json") {
                velo.join(&x.name)
            } else {
                a.out.join(&x.name)
            };
            assert_eq!(fs::metadata(path).unwrap().len(), x.size);
        }
        let env: Value =
            serde_json::from_slice(&fs::read(a.out.join("server-env.json")).unwrap()).unwrap();
        assert_eq!(env["FAIRPLAY_LATEST_APP_VERSION_WINDOWS"], "0.9.0");
        assert_eq!(env["FAIRPLAY_APP_UPDATE_URL_WINDOWS"], "/app/windows/");
        assert_eq!(
            env["FAIRPLAY_APP_UPDATE_SHA256_WINDOWS"],
            packed.artifacts[0].sha256
        );
        assert!(
            env["FAIRPLAY_APP_UPDATE_PACKAGES_WINDOWS"]["FairPlay.Exam-0.9.0-full.nupkg"]
                .is_string()
        );
        // the setup is a valid payload-carrying exe
        let setup = fs::read(a.out.join(SETUP_NAME)).unwrap();
        let split = payload::read_split(&mut Cursor::new(&setup)).unwrap();
        assert_eq!(split.stub_len, 7);
        // a tiny budget is reported, not hidden
        let mut tight = args(&t, &src, &stub);
        tight.budget = 10;
        tight.out = t.path().join("out2");
        assert!(!run(&tight).unwrap().within_budget);
        let rep: Value =
            serde_json::from_slice(&fs::read(tight.out.join("package-report.json")).unwrap())
                .unwrap();
        assert_eq!(rep["within_budget"], false);
    }

    #[test]
    fn download_budget_is_decimal_and_exclusive_for_every_download() {
        assert_eq!(BUDGET_BYTES, 20_000_000);
        let artifact = |name: &str, size| Artifact {
            name: name.into(),
            size,
            sha256: "00".repeat(32),
        };
        for (size, expected) in [(19_999_999, true), (20_000_000, false), (20_000_001, false)] {
            let files = [artifact(SETUP_NAME, size)];
            let value = report("1.0.0", &files, BUDGET_BYTES);
            assert_eq!(value["within_budget"], expected);
            assert_eq!(value["budget_bytes"], 20_000_000);
            assert_eq!(value["budget_exclusive"], true);
        }
        for name in [ZIP_NAME, "FairPlay.Exam-1.0.0-full.nupkg"] {
            assert_eq!(
                report(
                    "1.0.0",
                    &[artifact(SETUP_NAME, 1), artifact(name, BUDGET_BYTES)],
                    BUDGET_BYTES
                )["within_budget"],
                false
            );
        }
        assert_eq!(
            report(
                "1.0.0",
                &[
                    artifact(SETUP_NAME, 1),
                    artifact("releases.win.json", BUDGET_BYTES)
                ],
                BUDGET_BYTES
            )["within_budget"],
            true
        );
        assert_eq!(
            report("1.0.0", &[artifact(SETUP_NAME, 0)], BUDGET_BYTES)["within_budget"],
            false
        );
    }

    #[test]
    fn real_package_at_exact_budget_fails_cli_result_and_report() {
        let t = TempDir::new("pk-budget");
        let src = t.path().join("src");
        app(&src);
        let stub = t.path().join("stub.exe");
        fs::write(&stub, b"MZ stub").unwrap();
        let mut a = args(&t, &src, &stub);
        let first = run(&a).unwrap();
        let size = first.artifacts.iter().map(|a| a.size).max().unwrap();
        a.budget = size;
        assert!(!run(&a).unwrap().within_budget);
        let value: Value =
            serde_json::from_slice(&fs::read(a.out.join("package-report.json")).unwrap()).unwrap();
        assert_eq!(value["within_budget"], false);
        a.budget = size + 1;
        assert!(run(&a).unwrap().within_budget);
    }

    #[test]
    fn a_missing_feed_file_or_a_stub_with_a_payload_is_refused() {
        let t = TempDir::new("pk7");
        let src = t.path().join("src");
        app(&src);
        let stub = t.path().join("stub.exe");
        fs::write(&stub, b"MZ").unwrap();
        let velo = t.path().join("velo");
        fs::create_dir_all(&velo).unwrap();
        let mut a = args(&t, &src, &stub);
        a.velopack_dir = Some(velo);
        assert!(run(&a).is_err());
        let loaded = t.path().join("loaded.exe");
        fs::write(&loaded, payload::append(b"MZ", b"PK")).unwrap();
        let b = args(&t, &src, &loaded);
        assert!(run(&b).is_err());
    }

    #[test]
    fn argument_parsing() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let p = parse_args(&a(&[
            "--app-dir",
            "a",
            "--version",
            "1.2.3",
            "--stub",
            "s",
            "--out",
            "o",
            "--budget-bytes",
            "5",
        ]))
        .unwrap();
        assert_eq!((p.version.as_str(), p.budget), ("1.2.3", 5));
        assert!(parse_args(&a(&["--version", "1.2.3"])).is_err());
        assert!(
            parse_args(&a(&[
                "--app-dir",
                "a",
                "--version",
                "x",
                "--stub",
                "s",
                "--out",
                "o"
            ]))
            .is_err()
        );
        assert!(parse_args(&a(&["--bogus"])).is_err());
        assert!(parse_args(&a(&["--version"])).is_err());
    }

    #[test]
    fn server_env_matches_the_server_contract_names() {
        let env = server_env(
            "0.9.0",
            &[Artifact {
                name: SETUP_NAME.into(),
                size: 1,
                sha256: "a".repeat(64),
            }],
        );
        let object = env.as_object().unwrap();
        for k in [
            "FAIRPLAY_LATEST_APP_VERSION_WINDOWS",
            "FAIRPLAY_APP_UPDATE_URL_WINDOWS",
            "FAIRPLAY_APP_UPDATE_SETUP_URL_WINDOWS",
            "FAIRPLAY_APP_UPDATE_SHA256_WINDOWS",
            "FAIRPLAY_APP_UPDATE_PACKAGES_WINDOWS",
        ] {
            assert!(object.contains_key(k), "{k}");
        }
    }
}
