//! Size-limited, resumable, hash-verified downloads over any [`ByteSource`]. The Windows source
//! (`win::download::PinnedSource`) speaks HTTP/1.1 over the same pinned TLS as the API client.

use crate::error::{Result, UpdateError};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use url::Url;

pub const MAX_ATTEMPTS: u32 = 5;
const CHUNK: usize = 64 * 1024;

/// An open response body, already checked for status by the source's caller (see [`Opened::status`]).
pub struct Opened {
    pub status: u16,
    /// `Content-Range: bytes start-end/total` of a 206 answer.
    pub content_range: Option<(u64, u64, u64)>,
    pub content_length: Option<u64>,
    pub reader: Box<dyn Read>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceError {
    /// Network trouble that may pass: retry.
    Transient,
    /// TLS/pin/proxy/redirect refusal: never retried.
    Refused,
    Cancelled,
}

pub trait ByteSource {
    /// GET `url`, with `Range: bytes=<start>-` when `start > 0`.
    fn open(&self, url: &Url, start: u64) -> std::result::Result<Opened, SourceError>;
}

pub trait Sleeper {
    fn sleep(&self, duration: Duration);
}

pub struct ThreadSleeper;

impl Sleeper for ThreadSleeper {
    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

pub struct Options<'a> {
    pub sleeper: &'a dyn Sleeper,
    /// Polled between chunks; `false` cancels (an exam started, the user closed the window).
    pub keep_going: &'a dyn Fn() -> bool,
    /// `(downloaded, total)` after each chunk.
    pub progress: &'a mut dyn FnMut(u64, u64),
}

fn backoff(attempt: u32) -> Duration {
    Duration::from_secs(1 << attempt.min(4))
}

enum Step {
    Done,
    Retry(UpdateError),
}

fn part_path(dest: &Path) -> PathBuf {
    let mut name = dest
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".part");
    dest.with_file_name(name)
}

fn hash_file_prefix(path: &Path, hasher: &mut Sha256) -> io::Result<u64> {
    let mut file = File::open(path)?;
    let mut buf = vec![0u8; CHUNK];
    let mut total = 0;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok(total);
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
}

/// Download `url` to `dest`, exactly `expected_size` bytes with the SHA-256 `expected_sha256` (lower-case hex).
/// A partial `dest.part` from an earlier try is resumed with a Range request when the server supports it.
/// On success `dest` exists and is verified; on any failure no unverified `dest` is left behind.
pub fn download_verified(
    source: &dyn ByteSource,
    url: &Url,
    dest: &Path,
    expected_size: u64,
    expected_sha256: &str,
    options: &mut Options<'_>,
) -> Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let part = part_path(dest);
    let mut attempt = 0;
    loop {
        crate::fsutil::single_file_present(dest)?;
        crate::fsutil::single_file_present(&part)?;
        attempt += 1;
        match once(source, url, &part, expected_size, expected_sha256, options) {
            Ok(Step::Done) => {
                if !(options.keep_going)() {
                    return Err(UpdateError::Cancelled);
                }
                crate::fsutil::remove_file_if_exists(dest)?;
                fs::rename(&part, dest)?;
                return Ok(());
            }
            Ok(Step::Retry(error)) => {
                if attempt >= MAX_ATTEMPTS {
                    return Err(error);
                }
                if !(options.keep_going)() {
                    return Err(UpdateError::Cancelled);
                }
                options.sleeper.sleep(backoff(attempt));
            }
            Err(error) => {
                if !matches!(error, UpdateError::Cancelled | UpdateError::Offline) {
                    let _ = fs::remove_file(&part);
                }
                return Err(error);
            }
        }
    }
}

fn once(
    source: &dyn ByteSource,
    url: &Url,
    part: &Path,
    expected_size: u64,
    expected_sha256: &str,
    options: &mut Options<'_>,
) -> Result<Step> {
    if !(options.keep_going)() {
        return Err(UpdateError::Cancelled);
    }
    let mut existing = fs::metadata(part).map(|m| m.len()).unwrap_or(0);
    if existing > expected_size {
        fs::remove_file(part)?;
        existing = 0;
    }
    let mut hasher = Sha256::new();
    let mut have;
    let mut resumed = false;
    if existing < expected_size {
        let opened = match source.open(url, existing) {
            Ok(o) => o,
            Err(SourceError::Transient) => return Ok(Step::Retry(UpdateError::Offline)),
            Err(SourceError::Refused) => return Err(UpdateError::BadAnswer("download refused")),
            Err(SourceError::Cancelled) => return Err(UpdateError::Cancelled),
        };
        match opened.status {
            200 => {
                if opened.content_length.is_some_and(|n| n != expected_size) {
                    return Err(
                        if opened.content_length.is_some_and(|n| n > expected_size) {
                            UpdateError::TooLarge
                        } else {
                            UpdateError::BadFeed("size differs from the feed")
                        },
                    );
                }
                existing = 0;
            }
            206 => {
                let Some((start, end, total)) = opened.content_range else {
                    return Err(UpdateError::BadAnswer("206 without Content-Range"));
                };
                if start != existing || total != expected_size || end.checked_add(1) != Some(total)
                {
                    return Err(UpdateError::BadAnswer("Content-Range does not match"));
                }
                if opened.content_length.is_some_and(|n| n != total - start) {
                    return Err(UpdateError::BadAnswer(
                        "partial Content-Length does not match",
                    ));
                }
                resumed = existing > 0;
            }
            416 => {
                let _ = fs::remove_file(part);
                return Ok(Step::Retry(UpdateError::Offline));
            }
            408 | 425 | 429 | 500..=599 => return Ok(Step::Retry(UpdateError::Offline)),
            _ => return Err(UpdateError::BadAnswer("unexpected download status")),
        }
        let mut file = if existing > 0 {
            hash_file_prefix(part, &mut hasher)?;
            OpenOptions::new().append(true).open(part)?
        } else {
            File::create(part)?
        };
        have = existing;
        let mut reader = opened.reader.take(expected_size - existing + 1);
        let mut buf = vec![0u8; CHUNK];
        loop {
            if !(options.keep_going)() {
                return Err(UpdateError::Cancelled);
            }
            let n = match reader.read(&mut buf) {
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    file.flush()?;
                    return Ok(Step::Retry(UpdateError::Offline));
                }
            };
            if n == 0 {
                break;
            }
            have += n as u64;
            if have > expected_size {
                return Err(UpdateError::TooLarge);
            }
            hasher.update(&buf[..n]);
            file.write_all(&buf[..n])?;
            (options.progress)(have, expected_size);
        }
        file.sync_all()?;
        if have < expected_size {
            return Ok(Step::Retry(UpdateError::Offline));
        }
    } else {
        // The whole file is already there from an earlier run: only verify it.
        have = hash_file_prefix(part, &mut hasher)?;
        resumed = true;
    }
    debug_assert_eq!(have, expected_size);
    let actual = hex::encode(hasher.finalize());
    if actual == expected_sha256 {
        return Ok(Step::Done);
    }
    let _ = fs::remove_file(part);
    if resumed {
        // A bad prefix from an earlier run: start over once before blaming the server.
        return Ok(Step::Retry(UpdateError::HashMismatch));
    }
    Err(UpdateError::HashMismatch)
}

/// Download a small file (the feed) into memory: at most `max` bytes, status 200 only, three tries.
pub fn fetch_small(
    source: &dyn ByteSource,
    url: &Url,
    max: u64,
    sleeper: &dyn Sleeper,
    keep_going: &dyn Fn() -> bool,
) -> Result<Vec<u8>> {
    let mut last = UpdateError::Offline;
    for attempt in 1..=3 {
        if !keep_going() {
            return Err(UpdateError::Cancelled);
        }
        match source.open(url, 0) {
            Ok(opened) if opened.status == 200 => {
                if opened.content_length.is_some_and(|n| n > max) {
                    return Err(UpdateError::TooLarge);
                }
                let mut bytes = Vec::new();
                let mut reader = opened.reader.take(max.saturating_add(1));
                let mut buffer = vec![0; CHUNK];
                let read_result = loop {
                    if !keep_going() {
                        return Err(UpdateError::Cancelled);
                    }
                    match reader.read(&mut buffer) {
                        Ok(0) => break Ok(()),
                        Ok(n) => bytes.extend_from_slice(&buffer[..n]),
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                        Err(error) => break Err(error),
                    }
                };
                if !keep_going() {
                    return Err(UpdateError::Cancelled);
                }
                if read_result.is_err() {
                    last = UpdateError::Offline;
                } else if bytes.len() as u64 > max {
                    return Err(UpdateError::TooLarge);
                } else if opened
                    .content_length
                    .is_some_and(|n| n != bytes.len() as u64)
                {
                    last = UpdateError::Offline;
                } else {
                    return Ok(bytes);
                }
            }
            Ok(opened) if matches!(opened.status, 408 | 425 | 429 | 500..=599) => {
                last = UpdateError::Offline
            }
            Ok(_) => return Err(UpdateError::BadAnswer("unexpected status for the feed")),
            Err(SourceError::Transient) => last = UpdateError::Offline,
            Err(SourceError::Refused) => return Err(UpdateError::BadAnswer("download refused")),
            Err(SourceError::Cancelled) => return Err(UpdateError::Cancelled),
        }
        if attempt < 3 {
            sleeper.sleep(backoff(attempt));
        }
    }
    Err(last)
}

#[cfg(test)]
pub(crate) mod mock {
    use super::*;
    use std::cell::RefCell;
    use std::io::Cursor;

    /// A server with a fixed body that can fail the first N requests in chosen ways.
    pub struct MockSource {
        pub body: Vec<u8>,
        pub honor_range: bool,
        /// Consumed front to back, one per request; empty = serve normally.
        pub script: RefCell<Vec<Fault>>,
        pub requests: RefCell<Vec<u64>>,
    }

    #[derive(Clone, Copy)]
    pub enum Fault {
        Status(u16),
        Network,
        /// Send only this many bytes, then the connection breaks (read error).
        CutAfter(usize),
        /// Send only this many bytes and close cleanly (short body).
        ShortAfter(usize),
        BadContentRange,
        ExtraBytes(usize),
        WrongLength(u64),
    }

    struct Breaking(Cursor<Vec<u8>>);
    impl Read for Breaking {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            let n = self.0.read(out)?;
            if n == 0 {
                Err(io::Error::new(io::ErrorKind::ConnectionReset, "cut"))
            } else {
                Ok(n)
            }
        }
    }

    impl MockSource {
        pub fn new(body: Vec<u8>) -> Self {
            Self {
                body,
                honor_range: true,
                script: RefCell::new(Vec::new()),
                requests: RefCell::new(Vec::new()),
            }
        }
        pub fn with(self, faults: &[Fault]) -> Self {
            *self.script.borrow_mut() = faults.to_vec();
            self
        }
    }

    impl ByteSource for MockSource {
        fn open(&self, _url: &Url, start: u64) -> std::result::Result<Opened, SourceError> {
            self.requests.borrow_mut().push(start);
            let fault = {
                let mut s = self.script.borrow_mut();
                if s.is_empty() {
                    None
                } else {
                    Some(s.remove(0))
                }
            };
            let total = self.body.len() as u64;
            let (status, from) = if start > 0 && self.honor_range {
                (206, start)
            } else {
                (200, 0)
            };
            let mut slice = self.body[from as usize..].to_vec();
            let mut range = (status == 206).then_some((from, total.saturating_sub(1), total));
            let mut length = Some(slice.len() as u64);
            let mut status = status;
            let mut breaking = false;
            match fault {
                None => {}
                Some(Fault::Status(s)) => {
                    return Ok(Opened {
                        status: s,
                        content_range: None,
                        content_length: Some(0),
                        reader: Box::new(Cursor::new(vec![])),
                    });
                }
                Some(Fault::Network) => return Err(SourceError::Transient),
                Some(Fault::CutAfter(n)) => {
                    slice.truncate(n);
                    breaking = true;
                }
                Some(Fault::ShortAfter(n)) => {
                    slice.truncate(n);
                    length = None;
                }
                Some(Fault::BadContentRange) => {
                    status = 206;
                    range = Some((from + 1, total.saturating_sub(1), total));
                }
                Some(Fault::ExtraBytes(n)) => {
                    slice.extend(std::iter::repeat_n(7u8, n));
                    length = None;
                }
                Some(Fault::WrongLength(n)) => length = Some(n),
            }
            let reader: Box<dyn Read> = if breaking {
                Box::new(Breaking(Cursor::new(slice)))
            } else {
                Box::new(Cursor::new(slice))
            };
            Ok(Opened {
                status,
                content_range: range,
                content_length: length,
                reader,
            })
        }
    }

    pub struct NoSleep;
    impl Sleeper for NoSleep {
        fn sleep(&self, _: Duration) {}
    }
}

#[cfg(test)]
mod tests {
    use super::mock::*;
    use super::*;
    use crate::testutil::TempDir;
    use std::cell::Cell;

    fn body(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i * 31 % 251) as u8).collect()
    }

    fn sha(b: &[u8]) -> String {
        hex::encode(Sha256::digest(b))
    }

    fn url() -> Url {
        Url::parse("https://dku.speakupai.uz/app/windows/FairPlay.Exam-1.0.0-full.nupkg").unwrap()
    }

    fn run(source: &MockSource, dest: &Path, size: u64, hash: &str) -> Result<()> {
        let mut progress = |_: u64, _: u64| {};
        let mut o = Options {
            sleeper: &NoSleep,
            keep_going: &|| true,
            progress: &mut progress,
        };
        download_verified(source, &url(), dest, size, hash, &mut o)
    }

    #[test]
    fn plain_download_verifies_and_leaves_no_part_file() {
        let t = TempDir::new("dl1");
        let b = body(200_000);
        let dest = t.path().join("p.nupkg");
        run(&MockSource::new(b.clone()), &dest, b.len() as u64, &sha(&b)).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b);
        assert!(!part_path(&dest).exists());
    }

    #[test]
    fn cancellation_before_publication_preserves_destination_and_verified_part() {
        let t = TempDir::new("cancel-publication");
        let bytes = body(4000);
        let dest = t.path().join("p.nupkg");
        let previous = b"previous verified package";
        fs::write(&dest, previous).unwrap();
        fs::write(part_path(&dest), &bytes).unwrap();
        let source = MockSource::new(bytes.clone());
        let polls = Cell::new(0);
        let keep = || {
            let first = polls.get() == 0;
            polls.set(polls.get() + 1);
            first
        };
        let mut progress = |_: u64, _: u64| {};
        let mut options = Options {
            sleeper: &NoSleep,
            keep_going: &keep,
            progress: &mut progress,
        };
        assert!(matches!(
            download_verified(
                &source,
                &url(),
                &dest,
                bytes.len() as u64,
                &sha(&bytes),
                &mut options,
            ),
            Err(UpdateError::Cancelled)
        ));
        assert_eq!(fs::read(&dest).unwrap(), previous);
        assert_eq!(fs::read(part_path(&dest)).unwrap(), bytes);
        assert!(source.requests.borrow().is_empty());
        assert_eq!(polls.get(), 2);
    }

    #[test]
    fn a_cut_connection_resumes_with_a_range_request() {
        let t = TempDir::new("dl2");
        let b = body(300_000);
        let dest = t.path().join("p.nupkg");
        let s = MockSource::new(b.clone()).with(&[Fault::CutAfter(100_000)]);
        run(&s, &dest, b.len() as u64, &sha(&b)).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b);
        let requests = s.requests.borrow();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0], 0);
        assert!(requests[1] > 0 && requests[1] <= 100_000);
    }

    #[test]
    fn a_short_clean_body_is_retried_and_resumed() {
        let t = TempDir::new("dl3");
        let b = body(70_000);
        let dest = t.path().join("p");
        let s = MockSource::new(b.clone()).with(&[Fault::ShortAfter(10_000)]);
        run(&s, &dest, b.len() as u64, &sha(&b)).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b);
    }

    #[test]
    fn a_server_without_range_support_restarts_from_zero() {
        let t = TempDir::new("dl4");
        let b = body(150_000);
        let dest = t.path().join("p");
        let mut s = MockSource::new(b.clone()).with(&[Fault::CutAfter(60_000)]);
        s.honor_range = false;
        run(&s, &dest, b.len() as u64, &sha(&b)).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b);
        assert_eq!(s.requests.borrow().len(), 2);
    }

    #[test]
    fn transient_statuses_are_retried_but_not_forever() {
        let t = TempDir::new("dl5");
        let b = body(1000);
        let dest = t.path().join("p");
        let s = MockSource::new(b.clone()).with(&[
            Fault::Status(503),
            Fault::Network,
            Fault::Status(429),
        ]);
        run(&s, &dest, 1000, &sha(&b)).unwrap();
        let always = MockSource::new(b.clone()).with(&[Fault::Status(503); 10]);
        assert!(matches!(
            run(&always, &t.path().join("q"), 1000, &sha(&b)),
            Err(UpdateError::Offline)
        ));
        assert_eq!(always.requests.borrow().len() as u32, MAX_ATTEMPTS);
    }

    #[test]
    fn permanent_statuses_fail_at_once() {
        let t = TempDir::new("dl6");
        for status in [301, 403, 404] {
            let s = MockSource::new(body(10)).with(&[Fault::Status(status)]);
            assert!(matches!(
                run(&s, &t.path().join("p"), 10, &"0".repeat(64)),
                Err(UpdateError::BadAnswer(_))
            ));
            assert_eq!(s.requests.borrow().len(), 1);
        }
    }

    #[test]
    fn wrong_hash_is_refused_and_deleted() {
        let t = TempDir::new("dl7");
        let b = body(5000);
        let dest = t.path().join("p");
        let s = MockSource::new(b.clone());
        assert!(matches!(
            run(&s, &dest, 5000, &sha(b"other")),
            Err(UpdateError::HashMismatch)
        ));
        assert!(!dest.exists() && !part_path(&dest).exists());
    }

    #[test]
    fn a_corrupt_resume_prefix_is_discarded_and_retried_once() {
        let t = TempDir::new("dl8");
        let b = body(5000);
        let dest = t.path().join("p");
        fs::write(part_path(&dest), vec![9u8; 1000]).unwrap();
        run(&MockSource::new(b.clone()), &dest, 5000, &sha(&b)).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b);
    }

    #[test]
    fn an_already_complete_part_file_is_only_verified() {
        let t = TempDir::new("dl9");
        let b = body(4000);
        let dest = t.path().join("p");
        fs::write(part_path(&dest), &b).unwrap();
        let s = MockSource::new(b.clone());
        run(&s, &dest, 4000, &sha(&b)).unwrap();
        assert!(s.requests.borrow().is_empty());
    }

    #[test]
    fn size_limits_stop_oversized_bodies() {
        let t = TempDir::new("dl10");
        let b = body(2000);
        // the server sends more than the feed announced
        let s = MockSource::new(b.clone()).with(&[Fault::ExtraBytes(500)]);
        assert!(matches!(
            run(&s, &t.path().join("p"), 2000, &sha(&b)),
            Err(UpdateError::TooLarge)
        ));
        assert!(!part_path(&t.path().join("p")).exists());
        // Content-Length bigger / smaller than the feed
        let s = MockSource::new(b.clone()).with(&[Fault::WrongLength(9_999_999)]);
        assert!(matches!(
            run(&s, &t.path().join("q"), 2000, &sha(&b)),
            Err(UpdateError::TooLarge)
        ));
        let s = MockSource::new(b.clone()).with(&[Fault::WrongLength(5)]);
        assert!(matches!(
            run(&s, &t.path().join("r"), 2000, &sha(&b)),
            Err(UpdateError::BadFeed(_))
        ));
    }

    #[test]
    fn a_wrong_content_range_is_refused() {
        let t = TempDir::new("dl11");
        let b = body(4000);
        let dest = t.path().join("p");
        fs::write(part_path(&dest), &b[..1000]).unwrap();
        let s = MockSource::new(b.clone()).with(&[Fault::BadContentRange]);
        assert!(matches!(
            run(&s, &dest, 4000, &sha(&b)),
            Err(UpdateError::BadAnswer(_))
        ));
    }

    #[test]
    fn cancelling_keeps_the_partial_file_and_stops() {
        let t = TempDir::new("dl12");
        let b = body(400_000);
        let dest = t.path().join("p");
        let polls = Cell::new(0);
        let keep = || {
            polls.set(polls.get() + 1);
            polls.get() < 4
        };
        let mut progress = |_: u64, _: u64| {};
        let mut o = Options {
            sleeper: &NoSleep,
            keep_going: &keep,
            progress: &mut progress,
        };
        let r = download_verified(
            &MockSource::new(b.clone()),
            &url(),
            &dest,
            b.len() as u64,
            &sha(&b),
            &mut o,
        );
        assert!(matches!(r, Err(UpdateError::Cancelled)));
        assert!(!dest.exists());
        assert!(part_path(&dest).exists());
    }

    #[test]
    fn progress_reports_up_to_the_total() {
        let t = TempDir::new("dl13");
        let b = body(150_000);
        let mut last = (0, 0);
        let mut progress = |a: u64, b: u64| last = (a, b);
        let mut o = Options {
            sleeper: &NoSleep,
            keep_going: &|| true,
            progress: &mut progress,
        };
        download_verified(
            &MockSource::new(b.clone()),
            &url(),
            &t.path().join("p"),
            150_000,
            &sha(&b),
            &mut o,
        )
        .unwrap();
        assert_eq!(last, (150_000, 150_000));
    }

    #[test]
    fn partial_content_length_must_match_the_remaining_range() {
        let t = TempDir::new("partial-length");
        let dest = t.path().join("p");
        let bytes = body(1000);
        fs::write(part_path(&dest), &bytes[..100]).unwrap();
        let source = MockSource::new(bytes.clone()).with(&[Fault::WrongLength(1000)]);
        assert!(matches!(
            run(&source, &dest, 1000, &sha(&bytes)),
            Err(UpdateError::BadAnswer(_))
        ));
        assert!(!dest.exists());
        assert!(!part_path(&dest).exists());
    }

    #[test]
    fn small_fetch_checks_cancellation_during_body_reads() {
        let source = MockSource::new(body(CHUNK * 4));
        let polls = Cell::new(0);
        let keep = || {
            polls.set(polls.get() + 1);
            polls.get() < 4
        };
        assert!(matches!(
            fetch_small(&source, &url(), (CHUNK * 4) as u64, &NoSleep, &keep),
            Err(UpdateError::Cancelled)
        ));
        assert_eq!(source.requests.borrow().len(), 1);
    }

    #[test]
    fn small_fetch_has_a_hard_limit() {
        let b = body(1000);
        let s = MockSource::new(b.clone());
        assert_eq!(
            fetch_small(&s, &url(), 1000, &NoSleep, &|| true).unwrap(),
            b
        );
        assert!(matches!(
            fetch_small(&s, &url(), 999, &NoSleep, &|| true),
            Err(UpdateError::TooLarge)
        ));
        let s = MockSource::new(b.clone()).with(&[Fault::ExtraBytes(5000)]);
        assert!(matches!(
            fetch_small(&s, &url(), 1000, &NoSleep, &|| true),
            Err(UpdateError::TooLarge)
        ));
        let s = MockSource::new(b).with(&[Fault::Status(404)]);
        assert!(fetch_small(&s, &url(), 1000, &NoSleep, &|| true).is_err());
    }
    #[test]
    fn hardlinked_download_slots_are_refused_without_network_or_mutation() {
        for partial in [false, true] {
            let t = TempDir::new("hardlinked-download");
            let dest = t.path().join("package");
            let outside = t.path().join("outside");
            fs::write(&outside, b"keep").unwrap();
            let linked = if partial {
                part_path(&dest)
            } else {
                dest.clone()
            };
            fs::hard_link(&outside, &linked).unwrap();
            let source = MockSource::new(b"replacement".to_vec());
            let mut progress = |_: u64, _: u64| {};
            let mut options = Options {
                sleeper: &NoSleep,
                keep_going: &|| true,
                progress: &mut progress,
            };
            assert!(
                download_verified(&source, &url(), &dest, 11, &"0".repeat(64), &mut options)
                    .is_err()
            );
            assert!(source.requests.borrow().is_empty());
            assert_eq!(fs::read(&outside).unwrap(), b"keep");
            assert_eq!(fs::read(&linked).unwrap(), b"keep");
        }
    }
}
