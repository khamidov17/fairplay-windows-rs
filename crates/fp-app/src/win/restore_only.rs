pub fn run() -> i32 {
    if !fp_windows::session_account::startup_allowed().unwrap_or(false) {
        return 2;
    }
    let entry = fp_windows::run_once::RunOnce::default();
    let Ok(_legacy_instance) = fp_windows::run_once::LegacyInstanceGuard::acquire() else {
        let _ = entry.arm_current();
        return 1;
    };
    let Ok(directory) = super::data_dir() else {
        return 2;
    };
    let clean = fp_windows::run_once::restore_exclusive(&directory, |lease| {
        fp_lockdown::win::ports::restore_all(lease).is_ok_and(|outcome| outcome.clean())
            && entry.clear().is_ok()
            && entry.remove_legacy().is_ok()
    });
    if matches!(clean, Ok(true)) {
        0
    } else {
        let _ = entry.arm_current();
        1
    }
}
