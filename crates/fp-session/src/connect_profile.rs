//! The one WebView2 profile of the connected-website views (owner decision 2026-12-07; C#
//! `ConnectProfile`, Mac: the site browser and the exam share one store).
//!
//! The unlocked site browser and the exam lock use the same named, normal (not InPrivate)
//! profile, so the site's sign-in carries into the lock and the HTTP disk cache survives between
//! runs. Everything personal (everything except the disk cache) is cleared when the LAST view of
//! the profile closes and before the first page of a run loads. The lock itself never clears the
//! profile: closing the exam view while the site browser is alive clears nothing, whatever the
//! caller asked for.
//!
//! This module is the portable decision. The Windows shell maps [`PERSONAL_DATA`] onto
//! `COREWEBVIEW2_BROWSING_DATA_KINDS` and performs the clear.

/// The WebView2 profile name every connected-website view uses.
pub const PROFILE_NAME: &str = "fpconnect";

/// WebView2 `COREWEBVIEW2_BROWSING_DATA_KINDS` bit values (SDK constants; the Windows shell
/// asserts at compile time that they equal the generated bindings).
pub mod kinds {
    pub const FILE_SYSTEMS: u32 = 1;
    pub const INDEXED_DB: u32 = 2;
    pub const LOCAL_STORAGE: u32 = 4;
    pub const WEB_SQL: u32 = 8;
    pub const CACHE_STORAGE: u32 = 16;
    pub const ALL_DOM_STORAGE: u32 = 32;
    pub const COOKIES: u32 = 64;
    pub const ALL_SITE: u32 = 128;
    pub const DISK_CACHE: u32 = 256;
    pub const DOWNLOAD_HISTORY: u32 = 512;
    pub const GENERAL_AUTOFILL: u32 = 1024;
    pub const PASSWORD_AUTOSAVE: u32 = 2048;
    pub const BROWSING_HISTORY: u32 = 4096;
    pub const SETTINGS: u32 = 8192;
    pub const ALL_PROFILE: u32 = 16384;
    pub const SERVICE_WORKERS: u32 = 32768;
}

/// Everything personal, spelled out kind by kind: all site data (cookies and all DOM storage:
/// file systems, IndexedDB, local storage, Web SQL, CacheStorage), service workers, download
/// history, autofill, saved passwords, browsing history and settings. The HTTP disk cache is
/// deliberately absent. (`ALL_PROFILE` is not used: it is a bit of its own, so `ALL_PROFILE &
/// !DISK_CACHE` is still `ALL_PROFILE`, which does not say that the disk cache stays.)
pub const PERSONAL_DATA: u32 = kinds::ALL_SITE
    | kinds::SERVICE_WORKERS
    | kinds::DOWNLOAD_HISTORY
    | kinds::GENERAL_AUTOFILL
    | kinds::PASSWORD_AUTOSAVE
    | kinds::BROWSING_HISTORY
    | kinds::SETTINGS;

/// What opening a view of the profile means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Joined {
    /// Nothing else uses the profile: whatever personal data an earlier run left behind (a crash,
    /// a forced exit) goes before any page of this view loads. The disk cache stays.
    First,
    /// Another view already uses the profile (its sign-in is shared); nothing is cleared.
    Shared,
}

/// What closing a view of the profile means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Left {
    /// The last view closed: the personal data is cleared (while its page still exists).
    Last,
    /// Another view still uses the profile: nothing is cleared.
    Others,
}

/// How many views use the profile right now.
#[derive(Debug, Default)]
pub struct Users {
    count: usize,
}

impl Users {
    pub fn acquire(&mut self) -> Joined {
        self.count += 1;
        if self.count == 1 {
            Joined::First
        } else {
            Joined::Shared
        }
    }

    /// A view closes. A release without a matching acquire counts as the last one and leaves the
    /// count at zero.
    pub fn release(&mut self) -> Left {
        self.count = self.count.saturating_sub(1);
        if self.count == 0 {
            Left::Last
        } else {
            Left::Others
        }
    }

    pub fn count(&self) -> usize {
        self.count
    }
}

/// What the shell does with the pane(s) of a view that is closing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseAction {
    /// Clear [`PERSONAL_DATA`] (disk cache kept), then close the panes.
    ClearPersonalDataThenClose,
    /// Close the panes, clear nothing.
    CloseOnly,
}

/// The close of a view of the profile. The caller's request to wipe is ignored on purpose: the
/// exam lock (or any other caller) never clears the shared profile; only the last view to close
/// does.
pub fn close_action(_wipe_requested: bool, left: Left) -> CloseAction {
    match left {
        Left::Last => CloseAction::ClearPersonalDataThenClose,
        Left::Others => CloseAction::CloseOnly,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn personal_data_is_everything_but_the_disk_cache() {
        assert_eq!(PERSONAL_DATA & kinds::DISK_CACHE, 0);
        for kind in [
            kinds::ALL_SITE,
            kinds::SERVICE_WORKERS,
            kinds::DOWNLOAD_HISTORY,
            kinds::GENERAL_AUTOFILL,
            kinds::PASSWORD_AUTOSAVE,
            kinds::BROWSING_HISTORY,
            kinds::SETTINGS,
        ] {
            assert_eq!(PERSONAL_DATA & kind, kind);
        }
        // The composite kinds are not listed twice: ALL_SITE covers cookies and DOM storage.
        assert_eq!(PERSONAL_DATA & kinds::ALL_PROFILE, 0);
    }

    #[test]
    fn kind_values_are_the_sdk_values() {
        let named = [
            (kinds::FILE_SYSTEMS, 1 << 0),
            (kinds::INDEXED_DB, 1 << 1),
            (kinds::LOCAL_STORAGE, 1 << 2),
            (kinds::WEB_SQL, 1 << 3),
            (kinds::CACHE_STORAGE, 1 << 4),
            (kinds::ALL_DOM_STORAGE, 1 << 5),
            (kinds::COOKIES, 1 << 6),
            (kinds::ALL_SITE, 1 << 7),
            (kinds::DISK_CACHE, 1 << 8),
            (kinds::DOWNLOAD_HISTORY, 1 << 9),
            (kinds::GENERAL_AUTOFILL, 1 << 10),
            (kinds::PASSWORD_AUTOSAVE, 1 << 11),
            (kinds::BROWSING_HISTORY, 1 << 12),
            (kinds::SETTINGS, 1 << 13),
            (kinds::ALL_PROFILE, 1 << 14),
            (kinds::SERVICE_WORKERS, 1 << 15),
        ];
        for (value, expected) in named {
            assert_eq!(value, expected);
        }
    }

    #[test]
    fn first_view_clears_stale_data_and_later_views_share_the_sign_in() {
        let mut users = Users::default();
        assert_eq!(users.acquire(), Joined::First);
        assert_eq!(users.acquire(), Joined::Shared);
        assert_eq!(users.acquire(), Joined::Shared);
        assert_eq!(users.count(), 3);
    }

    #[test]
    fn only_the_last_view_to_close_clears() {
        let mut users = Users::default();
        users.acquire(); // the site browser
        users.acquire(); // the exam view
        users.acquire(); // an allowed-site tab
        assert_eq!(users.release(), Left::Others);
        assert_eq!(users.release(), Left::Others);
        assert_eq!(users.release(), Left::Last);
        assert_eq!(users.count(), 0);
    }

    #[test]
    fn the_exam_lock_closing_never_clears_while_the_site_browser_lives() {
        let mut users = Users::default();
        users.acquire(); // the site browser the student came from
        users.acquire(); // the exam lock opens on the same profile
        let left = users.release(); // the exam view closes
        // The lock asks for a wipe (every close of an exam view does); it is ignored.
        assert_eq!(close_action(true, left), CloseAction::CloseOnly);
        assert_eq!(close_action(false, left), CloseAction::CloseOnly);
        // The site browser is the last view: it clears, whatever the request says.
        let left = users.release();
        assert_eq!(
            close_action(false, left),
            CloseAction::ClearPersonalDataThenClose
        );
        assert_eq!(
            close_action(true, left),
            CloseAction::ClearPersonalDataThenClose
        );
    }

    #[test]
    fn a_new_run_after_the_last_close_starts_as_first_again() {
        let mut users = Users::default();
        assert_eq!(users.acquire(), Joined::First);
        assert_eq!(users.release(), Left::Last);
        assert_eq!(users.acquire(), Joined::First);
    }

    #[test]
    fn an_unmatched_release_is_the_last_and_cannot_underflow() {
        let mut users = Users::default();
        assert_eq!(users.release(), Left::Last);
        assert_eq!(users.count(), 0);
        assert_eq!(users.acquire(), Joined::First);
    }

    #[test]
    fn the_profile_is_one_fixed_name() {
        assert_eq!(PROFILE_NAME, "fpconnect");
    }
}
