use super::public_source::PublicSource;
use super::transport::{PinnedSource, StopHandle};
use crate::development_feed::DevelopmentFeed;
use crate::download::{ByteSource, Opened, SourceError};
use fp_core::config::DevelopmentConfig;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use url::Url;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
};

pub struct DevelopmentSource {
    feed: DevelopmentFeed,
    http: Option<PinnedSource>,
    tls: PublicSource,
    file_stop: StopHandle,
}
impl DevelopmentSource {
    pub fn new(feed: DevelopmentFeed) -> Option<Self> {
        let http = if feed.base().scheme() == "http" {
            let config = DevelopmentConfig::from_environment(|name| {
                (name == "FAIRPLAY_SERVER").then(|| feed.base().to_string())
            })
            .ok()?;
            Some(PinnedSource::from_development(&config)?)
        } else {
            None
        };
        Some(Self {
            feed,
            http,
            tls: PublicSource::new(),
            file_stop: StopHandle::default(),
        })
    }
    pub fn stop_handles(&self) -> Vec<StopHandle> {
        let mut result = vec![self.file_stop.clone(), self.tls.stop_handle()];
        if let Some(http) = &self.http {
            result.push(http.stop_handle());
        }
        result
    }
    fn file(&self, url: &Url, start: u64) -> Result<Opened, SourceError> {
        let path = url.to_file_path().map_err(|_| SourceError::Refused)?;
        let mut parents = Vec::new();
        for parent in path
            .ancestors()
            .skip(1)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            let file = OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(parent)
                .map_err(|_| SourceError::Refused)?;
            let metadata = file.metadata().map_err(|_| SourceError::Refused)?;
            if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            {
                return Err(SourceError::Refused);
            }
            parents.push(file);
        }
        let mut file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)
            .map_err(|_| SourceError::Refused)?;
        let metadata = file.metadata().map_err(|_| SourceError::Refused)?;
        let size = metadata.len();
        if !metadata.is_file()
            || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || start >= size
            || size > crate::feed::MAX_PACKAGE_BYTES
        {
            return Err(SourceError::Refused);
        }
        file.seek(SeekFrom::Start(start))
            .map_err(|_| SourceError::Refused)?;
        Ok(Opened {
            status: if start == 0 { 200 } else { 206 },
            content_length: Some(size - start),
            content_range: (start > 0).then_some((start, size - 1, size)),
            reader: Box::new(LocalReader {
                file,
                _parents: parents,
                stop: self.file_stop.clone(),
            }),
        })
    }
}
struct LocalReader {
    file: File,
    _parents: Vec<File>,
    stop: StopHandle,
}
impl Read for LocalReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.stop.is_stopped() {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "cancelled",
            ));
        }
        self.file.read(buffer)
    }
}
impl ByteSource for DevelopmentSource {
    fn open(&self, url: &Url, start: u64) -> Result<Opened, SourceError> {
        if self.stop_handles().iter().any(StopHandle::is_stopped) {
            return Err(SourceError::Cancelled);
        }
        if !self.feed.allows(url) {
            return Err(SourceError::Refused);
        }
        match url.scheme() {
            "file" => self.file(url, start),
            "http" => self
                .http
                .as_ref()
                .ok_or(SourceError::Refused)?
                .open(url, start),
            "https" => {
                let mut current = url.clone();
                for hops in 0..=3 {
                    let (head, reader) = self.tls.connect(&current, start)?;
                    if matches!(head.status, 301 | 302 | 303 | 307 | 308) {
                        let target = current
                            .join(head.location.as_deref().ok_or(SourceError::Refused)?)
                            .map_err(|_| SourceError::Refused)?;
                        if hops == 3 || !self.feed.allows(&target) {
                            return Err(SourceError::Refused);
                        }
                        current = target;
                    } else {
                        return Ok(Opened {
                            status: head.status,
                            content_length: head.content_length,
                            content_range: head.content_range,
                            reader,
                        });
                    }
                }
                Err(SourceError::Refused)
            }
            _ => Err(SourceError::Refused),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_feed_streams_locked_bytes_with_ranges_and_cancellation() {
        let root = crate::testutil::TempDir::new("development-feed");
        std::fs::write(root.path().join("releases.win.json"), b"abcdef").unwrap();
        let feed = DevelopmentFeed::parse(root.path().to_str().unwrap()).unwrap();
        let url = feed.base().join("releases.win.json").unwrap();
        let source = DevelopmentSource::new(feed).unwrap();
        let mut response = source.open(&url, 2).unwrap();
        assert_eq!(response.status, 206);
        assert_eq!(response.content_range, Some((2, 5, 6)));
        assert!(std::fs::write(root.path().join("releases.win.json"), b"different").is_err());
        let mut bytes = Vec::new();
        response.reader.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"cdef");
        source.file_stop.stop();
        assert!(response.reader.read(&mut [0u8; 1]).is_err());
        assert!(
            response
                .reader
                .take(10)
                .read_to_end(&mut Vec::new())
                .is_err()
        );
        assert_eq!(source.open(&url, 0).err(), Some(SourceError::Cancelled));
    }
}
