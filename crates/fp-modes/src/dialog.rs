//! Browser dialogs (port of `BrowserDialogPolicy.cs`).

const FILE_DIALOG_CHILDREN: &[&str] = &[
    "DUIViewWndClassName",
    "DirectUIHWND",
    "SHELLDLL_DefView",
    "ComboBoxEx32",
];

/// Only a common file dialog (open, save, folder) of the browser process is closed. A JavaScript alert,
/// confirm or prompt is a plain message box without a file view, so it is never closed here and the page's
/// own dialog shows as in any browser.
pub fn should_close(
    class_name: &str,
    owned_by_browser_process: bool,
    child_classes: &[&str],
) -> bool {
    owned_by_browser_process
        && class_name == "#32770"
        && child_classes
            .iter()
            .any(|c| FILE_DIALOG_CHILDREN.contains(c))
}
