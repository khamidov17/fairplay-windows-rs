//! `.lnk` files through the shell's own `IShellLinkW` (correct target ID lists, icon, working directory).

use crate::error::{Result, UpdateError};
use crate::install::Shortcuts;
use std::path::Path;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize, IPersistFile,
};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows::core::{HSTRING, Interface};

pub struct ShellShortcuts;

struct ComScope(bool);

impl Drop for ComScope {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: balanced with the successful CoInitializeEx below.
            unsafe { CoUninitialize() };
        }
    }
}

fn fail(_: windows::core::Error) -> UpdateError {
    UpdateError::Install("could not create the shortcut")
}

impl Shortcuts for ShellShortcuts {
    fn create(
        &self,
        lnk: &Path,
        target: &Path,
        arguments: &str,
        working_dir: &Path,
        description: &str,
    ) -> Result<()> {
        if let Some(parent) = lnk.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // S_FALSE (already initialised on this thread) is fine; RPC_E_CHANGED_MODE means a different apartment: also usable.
        let init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let _scope = ComScope(init.is_ok());
        // SAFETY: plain COM calls on interfaces owned by this scope.
        unsafe {
            let link: IShellLinkW =
                CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(fail)?;
            link.SetPath(&HSTRING::from(target.as_os_str()))
                .map_err(fail)?;
            link.SetWorkingDirectory(&HSTRING::from(working_dir.as_os_str()))
                .map_err(fail)?;
            link.SetArguments(&HSTRING::from(arguments)).map_err(fail)?;
            link.SetDescription(&HSTRING::from(description))
                .map_err(fail)?;
            link.SetIconLocation(&HSTRING::from(target.as_os_str()), 0)
                .map_err(fail)?;
            let file: IPersistFile = link.cast().map_err(fail)?;
            file.Save(&HSTRING::from(lnk.as_os_str()), true)
                .map_err(fail)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    /// Read the shortcut back with the Windows scripting host: proves the shell accepts it and sees our values.
    #[test]
    fn a_created_shortcut_is_read_back_by_the_shell() {
        let short = std::env::temp_dir().join(format!("fp-update-lnk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&short);
        std::fs::create_dir_all(short.join("work dir")).unwrap();
        // The runner's temp path may use 8.3 short names; the shell reports long names.
        let base = std::path::PathBuf::from(
            std::fs::canonicalize(&short)
                .unwrap()
                .to_string_lossy()
                .trim_start_matches(r"\\?\"),
        );
        let exe = base.join("FairPlay.Shell.exe");
        std::fs::write(&exe, b"MZ").unwrap();
        let lnk = base.join("Menu").join("FairPlay.lnk");
        ShellShortcuts
            .create(&lnk, &exe, "--flag", &base.join("work dir"), "FairPlay")
            .unwrap();
        assert!(lnk.is_file());
        let script = format!(
            "$s=(New-Object -ComObject WScript.Shell).CreateShortcut('{}'); Write-Output $s.TargetPath; Write-Output $s.Arguments; Write-Output $s.WorkingDirectory; Write-Output $s.Description",
            lnk.display()
        );
        let out = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        let lines: Vec<&str> = text.lines().map(str::trim).collect();
        assert_eq!(
            lines[0].to_lowercase(),
            exe.to_string_lossy().to_lowercase()
        );
        assert_eq!(lines[1], "--flag");
        assert_eq!(
            lines[2].to_lowercase(),
            base.join("work dir").to_string_lossy().to_lowercase()
        );
        assert_eq!(lines[3], "FairPlay");
        // overwriting works
        ShellShortcuts
            .create(&lnk, &exe, "", &base, "FairPlay")
            .unwrap();
        std::fs::remove_dir_all(&base).unwrap();
    }
}
