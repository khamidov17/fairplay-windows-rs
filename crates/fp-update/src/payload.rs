//! The setup executable is `stub.exe || payload.zip || trailer`; the packager (`fp-pack`) appends, `fp-setup` reads
//! itself. The trailer is `"FPSETUP1" || payload_len (u64 LE) || SHA-256(payload)`. The hash catches a truncated or
//! corrupted download; authenticity is the published SHA-256 of the whole setup file (and, later, code signing).
//!
//! Payload zip: `payload.json`, `app/...` (the application folder), `webview2/MicrosoftEdgeWebview2Setup.exe`.

use crate::error::{Result, UpdateError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Seek, SeekFrom};

pub const MAGIC: &[u8; 8] = b"FPSETUP1";
pub const TRAILER_LEN: u64 = 8 + 8 + 32;
pub const MAX_PAYLOAD_BYTES: u64 = 64 * 1024 * 1024;
pub const INFO_FILE: &str = "payload.json";
pub const BOOTSTRAPPER_ENTRY: &str = "webview2/MicrosoftEdgeWebview2Setup.exe";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Info {
    pub version: String,
    #[serde(default)]
    pub bootstrapper_sha256: Option<String>,
}

pub fn append(stub: &[u8], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(stub.len() + payload.len() + TRAILER_LEN as usize);
    out.extend_from_slice(stub);
    out.extend_from_slice(payload);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    out.extend_from_slice(&Sha256::digest(payload));
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Split {
    pub stub_len: u64,
    pub payload_len: u64,
    pub sha256: [u8; 32],
}

/// Locate the payload at the end of `file` (total size from seeking).
pub fn read_split<R: Read + Seek>(file: &mut R) -> Result<Split> {
    let total = file.seek(SeekFrom::End(0))?;
    if total < TRAILER_LEN {
        return Err(UpdateError::Install("setup has no payload"));
    }
    file.seek(SeekFrom::Start(total - TRAILER_LEN))?;
    let mut trailer = [0u8; TRAILER_LEN as usize];
    file.read_exact(&mut trailer)?;
    if &trailer[..8] != MAGIC {
        return Err(UpdateError::Install("setup has no payload"));
    }
    let payload_len = u64::from_le_bytes(trailer[8..16].try_into().expect("8 bytes"));
    if payload_len == 0 || payload_len > MAX_PAYLOAD_BYTES || payload_len > total - TRAILER_LEN {
        return Err(UpdateError::Install("setup payload length is wrong"));
    }
    let mut sha256 = [0u8; 32];
    sha256.copy_from_slice(&trailer[16..]);
    Ok(Split {
        stub_len: total - TRAILER_LEN - payload_len,
        payload_len,
        sha256,
    })
}

/// Read the payload bytes and check their SHA-256 against the trailer.
pub fn read_payload<R: Read + Seek>(file: &mut R, split: &Split) -> Result<Vec<u8>> {
    file.seek(SeekFrom::Start(split.stub_len))?;
    let mut bytes = vec![0u8; split.payload_len as usize];
    file.read_exact(&mut bytes)?;
    if Sha256::digest(&bytes).as_slice() != split.sha256 {
        return Err(UpdateError::Install("setup payload is corrupted"));
    }
    Ok(bytes)
}

/// The stub (the part before the payload): what is written as `Uninstall.exe`.
pub fn read_stub<R: Read + Seek>(file: &mut R, split: &Split) -> Result<Vec<u8>> {
    file.seek(SeekFrom::Start(0))?;
    let mut bytes = vec![0u8; split.stub_len as usize];
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

pub fn read_info(zip_bytes: &[u8]) -> Result<Info> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(zip_bytes))
        .map_err(|_| UpdateError::Install("payload is not a zip"))?;
    let mut entry = zip
        .by_name(INFO_FILE)
        .map_err(|_| UpdateError::Install("payload has no payload.json"))?;
    let mut text = Vec::new();
    (&mut entry).take(64 * 1024).read_to_end(&mut text)?;
    serde_json::from_slice(&text).map_err(|_| UpdateError::Install("payload.json is invalid"))
}

pub fn read_bootstrapper(zip_bytes: &[u8]) -> Option<Vec<u8>> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(zip_bytes)).ok()?;
    let mut entry = zip.by_name(BOOTSTRAPPER_ENTRY).ok()?;
    if entry.size() > 16 * 1024 * 1024 {
        return None;
    }
    let mut bytes = Vec::new();
    (&mut entry)
        .take(16 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    fn payload_zip(version: &str, with_bootstrapper: bool) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let o = zip::write::SimpleFileOptions::default();
        zip.start_file(INFO_FILE, o).unwrap();
        let sha = with_bootstrapper.then(|| hex::encode(Sha256::digest(b"BOOT")));
        zip.write_all(
            serde_json::to_string(&Info {
                version: version.into(),
                bootstrapper_sha256: sha,
            })
            .unwrap()
            .as_bytes(),
        )
        .unwrap();
        zip.start_file("app/FairPlay.Shell.exe", o).unwrap();
        zip.write_all(b"MZ").unwrap();
        if with_bootstrapper {
            zip.start_file(BOOTSTRAPPER_ENTRY, o).unwrap();
            zip.write_all(b"BOOT").unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn append_and_read_round_trip() {
        let payload = payload_zip("1.0.0", true);
        let file = append(b"MZ stub bytes", &payload);
        let mut c = Cursor::new(file);
        let split = read_split(&mut c).unwrap();
        assert_eq!(split.stub_len, 13);
        assert_eq!(read_stub(&mut c, &split).unwrap(), b"MZ stub bytes");
        let back = read_payload(&mut c, &split).unwrap();
        assert_eq!(back, payload);
        let info = read_info(&back).unwrap();
        assert_eq!(info.version, "1.0.0");
        assert_eq!(read_bootstrapper(&back).unwrap(), b"BOOT");
        assert_eq!(
            info.bootstrapper_sha256.unwrap(),
            hex::encode(Sha256::digest(b"BOOT"))
        );
    }

    #[test]
    fn corruption_truncation_and_forgery_are_detected() {
        let payload = payload_zip("1.0.0", false);
        let file = append(b"stub", &payload);
        let mut flipped = file.clone();
        flipped[4 + 10] ^= 1;
        let mut c = Cursor::new(flipped);
        let s = read_split(&mut c).unwrap();
        assert!(read_payload(&mut c, &s).is_err());
        // truncated: the trailer is gone
        let mut c = Cursor::new(file[..file.len() - 5].to_vec());
        assert!(read_split(&mut c).is_err());
        // length field larger than the file
        let mut bad = file.clone();
        let n = bad.len();
        bad[n - 40..n - 32].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(read_split(&mut Cursor::new(bad)).is_err());
        // no payload at all (a stub without a trailer, e.g. Uninstall.exe)
        assert!(
            read_split(&mut Cursor::new(
                b"MZ plain exe with no payload at all, long enough....".to_vec()
            ))
            .is_err()
        );
        assert!(read_split(&mut Cursor::new(vec![1, 2, 3])).is_err());
    }

    #[test]
    fn missing_bootstrapper_is_none() {
        assert!(read_bootstrapper(&payload_zip("1.0.0", false)).is_none());
    }
}
