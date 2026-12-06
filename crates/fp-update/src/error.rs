use std::fmt;
use std::io;

/// Why an update or install step failed. The variants carry no secrets and no server text.
#[derive(Debug)]
pub enum UpdateError {
    /// An exam lock, bound exam or device test is active: nothing may be applied.
    Refused(fp_core::update::Refusal),
    Offline,
    /// The server (or the feed) answered something this client does not accept.
    BadAnswer(&'static str),
    BadFeed(&'static str),
    /// A download exceeded its size limit or the size announced by the feed.
    TooLarge,
    HashMismatch,
    BadPackage(&'static str),
    Cancelled,
    /// The new version is not newer than the installed one (no downgrades).
    NotNewer,
    Io(io::Error),
    Journal(&'static str),
    Registry(String),
    Install(&'static str),
    WebView2Missing,
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(r) => write!(f, "update refused: {}", r.wire_reason()),
            Self::Offline => f.write_str("the update server could not be reached"),
            Self::BadAnswer(why) => write!(f, "update answer refused: {why}"),
            Self::BadFeed(why) => write!(f, "update feed refused: {why}"),
            Self::TooLarge => f.write_str("download is larger than allowed"),
            Self::HashMismatch => f.write_str("download does not match its SHA-256"),
            Self::BadPackage(why) => write!(f, "update package refused: {why}"),
            Self::Cancelled => f.write_str("cancelled"),
            Self::NotNewer => {
                f.write_str("the offered version is not newer than the installed one")
            }
            Self::Io(e) => write!(f, "file operation failed: {e}"),
            Self::Journal(why) => write!(f, "update journal: {why}"),
            Self::Registry(why) => write!(f, "registry: {why}"),
            Self::Install(why) => write!(f, "install: {why}"),
            Self::WebView2Missing => f.write_str("Microsoft Edge WebView2 runtime is missing"),
        }
    }
}

impl std::error::Error for UpdateError {}

impl From<io::Error> for UpdateError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

pub type Result<T> = std::result::Result<T, UpdateError>;
