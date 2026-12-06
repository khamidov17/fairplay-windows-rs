fn main() {
    windows_resources();
    let root = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
        .join("../../assets/app-assets");
    println!("cargo:rerun-if-changed={}", root.display());
    let bytes = std::fs::read(root.join("manifest.json")).expect("bundled asset manifest missing");
    let manifest = fp_core::app_assets::parse(&bytes).expect("bundled asset manifest invalid");
    println!(
        "cargo:rustc-env=FAIRPLAY_ASSET_MANIFEST_SHA256={}",
        fp_core::app_assets::sha256(&bytes)
    );
    fp_core::app_assets::verify_pack(&root, &manifest)
        .expect("bundled asset pack failed verification");
}

fn windows_resources() {
    println!("cargo:rerun-if-env-changed=FAIRPLAY_VERSION");
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=../../assets/branding/FairPlay.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || !std::env::var("HOST")
            .unwrap_or_default()
            .contains("windows")
    {
        return;
    }
    let root = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let version = std::env::var("FAIRPLAY_VERSION").unwrap_or_else(|_| "0.9.0".into());
    let mut parts: Vec<u16> = version
        .split('.')
        .map(|part| {
            assert!(
                !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()),
                "invalid package version"
            );
            part.parse().expect("package version component overflow")
        })
        .collect();
    assert!((3..=4).contains(&parts.len()), "invalid package version");
    parts.resize(4, 0);
    let numeric = parts
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let dotted = parts
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(".");
    let path = |value: std::path::PathBuf| {
        let value = value.canonicalize().expect("resource file missing");
        let text = value
            .to_str()
            .expect("resource path is not Unicode")
            .replace('\\', "/");
        assert!(
            !text.contains('"') && !text.chars().any(char::is_control),
            "invalid resource path"
        );
        text.strip_prefix("//?/").unwrap_or(&text).to_owned()
    };
    let icon = path(root.join("../../assets/branding/FairPlay.ico"));
    let manifest = path(root.join("app.manifest"));
    let rc = format!(
        r#"101 ICON "{icon}"
1 24 "{manifest}"
1 VERSIONINFO
FILEVERSION {numeric}
PRODUCTVERSION {numeric}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "CompanyName", "FairPlay\0"
      VALUE "FileDescription", "FairPlay exam browser\0"
      VALUE "FileVersion", "{dotted}\0"
      VALUE "InternalName", "FairPlay.Shell\0"
      VALUE "OriginalFilename", "FairPlay.Shell.exe\0"
      VALUE "ProductName", "FairPlay\0"
      VALUE "ProductVersion", "{dotted}\0"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    );
    let source = out.join("fairplay.rc");
    let resource = out.join("fairplay.res");
    std::fs::write(&source, rc).expect("resource script write failed");
    let mut candidates = Vec::new();
    if let Some(paths) = std::env::var_os("PATH") {
        candidates.extend(std::env::split_paths(&paths).map(|path| path.join("rc.exe")));
    }
    if let Some(programs) = std::env::var_os("ProgramFiles(x86)") {
        let sdk = std::path::PathBuf::from(programs).join("Windows Kits/10/bin");
        let mut versions: Vec<_> = std::fs::read_dir(&sdk)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect();
        versions.sort_by(|a, b| b.cmp(a));
        candidates.extend(versions.into_iter().map(|path| path.join("x64/rc.exe")));
    }
    let compiler = candidates
        .into_iter()
        .find(|path| path.is_file())
        .expect("Windows SDK resource compiler rc.exe was not found");
    let status = std::process::Command::new(compiler)
        .arg("/nologo")
        .arg("/c65001")
        .arg("/fo")
        .arg(&resource)
        .arg(&source)
        .status()
        .expect("resource compiler could not start");
    assert!(status.success(), "Windows resources did not compile");
    println!("cargo:rustc-link-arg-bins={}", resource.display());
}
