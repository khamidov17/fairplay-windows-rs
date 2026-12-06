use crate::update::{UpdateAnswer, is_newer};
use quick_xml::{Reader, events::Event};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Seek, SeekFrom},
};

pub const MAX_FEED_BYTES: usize = 1024 * 1024;
pub const MAX_PACKAGE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_ENTRIES: usize = 16_384;
const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
const MAX_EXPANDED_BYTES: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidPackage;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FullRelease {
    package_id: String,
    version: String,
    filename: String,
    size: u64,
    sha256: [u8; 32],
}

impl FullRelease {
    pub fn package_id(&self) -> &str {
        &self.package_id
    }
    pub fn version(&self) -> &str {
        &self.version
    }
    pub fn filename(&self) -> &str {
        &self.filename
    }
    pub fn size(&self) -> u64 {
        self.size
    }
    pub fn sha256(&self) -> &[u8; 32] {
        &self.sha256
    }

    pub fn verify<R: Read + Seek>(&self, input: &mut R) -> Result<(), InvalidPackage> {
        input.rewind().map_err(|_| InvalidPackage)?;
        let mut hash = Sha256::new();
        let mut count = 0u64;
        let mut buffer = [0u8; 65_536];
        loop {
            let read = input.read(&mut buffer).map_err(|_| InvalidPackage)?;
            if read == 0 {
                break;
            }
            count = count.checked_add(read as u64).ok_or(InvalidPackage)?;
            if count > self.size {
                return Err(InvalidPackage);
            }
            hash.update(&buffer[..read]);
        }
        if count != self.size || hash.finalize().as_slice() != self.sha256 {
            return Err(InvalidPackage);
        }
        input.rewind().map_err(|_| InvalidPackage)?;
        self.inspect(input)
    }

    fn inspect<R: Read + Seek>(&self, input: &mut R) -> Result<(), InvalidPackage> {
        let expected_count = preflight_zip(input, self.size)?;
        let mut archive = zip::ZipArchive::new(input).map_err(|_| InvalidPackage)?;
        if archive.is_empty() || archive.len() != expected_count || archive.offset() != 0 {
            return Err(InvalidPackage);
        }
        let mut paths = BTreeMap::<String, bool>::new();
        let mut expanded = 0u64;
        let mut manifest = None;
        for index in 0..archive.len() {
            let entry = archive.by_index(index).map_err(|_| InvalidPackage)?;
            let path = entry.name();
            let key = path.trim_end_matches('/').to_ascii_lowercase();
            let prefix = format!("{key}/");
            if !safe_zip_path(path)
                || paths.contains_key(&key)
                || entry.encrypted()
                || entry.is_symlink()
                || (!entry.is_dir()
                    && paths
                        .range(prefix.clone()..)
                        .next()
                        .is_some_and(|(path, _)| path.starts_with(&prefix)))
            {
                return Err(InvalidPackage);
            }
            for (offset, _) in key.match_indices('/') {
                if paths.get(&key[..offset]) == Some(&false) {
                    return Err(InvalidPackage);
                }
            }
            paths.insert(key, entry.is_dir());
            expanded = expanded.checked_add(entry.size()).ok_or(InvalidPackage)?;
            if expanded > MAX_EXPANDED_BYTES {
                return Err(InvalidPackage);
            }
            if path.to_ascii_lowercase().ends_with(".nuspec") {
                if path.contains('/') || manifest.is_some() || entry.size() > MAX_MANIFEST_BYTES {
                    return Err(InvalidPackage);
                }
                manifest = Some(index);
            }
        }
        let mut bytes = Vec::new();
        archive
            .by_index(manifest.ok_or(InvalidPackage)?)
            .map_err(|_| InvalidPackage)?
            .take(MAX_MANIFEST_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| InvalidPackage)?;
        if bytes.len() as u64 > MAX_MANIFEST_BYTES {
            return Err(InvalidPackage);
        }
        verify_manifest(&bytes, &self.package_id, &self.version)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawFeed {
    assets: Vec<RawAsset>,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawAsset {
    package_id: String,
    version: String,
    #[serde(rename = "Type")]
    kind: String,
    file_name: String,
    #[serde(rename = "SHA256", default)]
    sha256: Option<String>,
    size: u64,
}

pub fn select_full_release(
    bytes: &[u8],
    expected_id: &str,
    current: &str,
    answer: Option<&UpdateAnswer>,
) -> Result<Option<FullRelease>, InvalidPackage> {
    if bytes.len() > MAX_FEED_BYTES
        || expected_id.is_empty()
        || expected_id.len() > 100
        || !expected_id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c))
        || !valid_version(current)
    {
        return Err(InvalidPackage);
    }
    let feed: RawFeed = serde_json::from_slice(bytes).map_err(|_| InvalidPackage)?;
    if feed.assets.len() > 1024 {
        return Err(InvalidPackage);
    }
    let mut paths = BTreeSet::new();
    let mut selected: Option<FullRelease> = None;
    for asset in feed.assets {
        if asset.kind != "Full" {
            continue;
        }
        if asset.package_id != expected_id
            || !valid_version(&asset.version)
            || asset.file_name != format!("{}-{}-full.nupkg", asset.package_id, asset.version)
            || !paths.insert(asset.file_name.to_ascii_lowercase())
            || asset.size == 0
            || asset.size > MAX_PACKAGE_BYTES
        {
            return Err(InvalidPackage);
        }
        let server_hash =
            answer.and_then(|a| a.package_sha256.get(&asset.file_name.to_ascii_lowercase()));
        let sha256 = asset
            .sha256
            .as_ref()
            .filter(|s| !s.is_empty())
            .or(server_hash)
            .ok_or(InvalidPackage)?;
        if sha256.len() != 64
            || !sha256.bytes().all(|c| c.is_ascii_hexdigit())
            || server_hash.is_some_and(|hash| !hash.eq_ignore_ascii_case(sha256))
        {
            return Err(InvalidPackage);
        }
        let mut digest = [0u8; 32];
        hex::decode_to_slice(sha256, &mut digest).map_err(|_| InvalidPackage)?;
        if is_newer(&asset.version, current)
            && selected
                .as_ref()
                .is_none_or(|old| is_newer(&asset.version, &old.version))
        {
            selected = Some(FullRelease {
                package_id: asset.package_id,
                version: asset.version,
                filename: asset.file_name,
                size: asset.size,
                sha256: digest,
            });
        }
    }
    Ok(selected)
}

fn valid_version(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 100
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".-+".contains(&c))
        && value.as_bytes()[0].is_ascii_digit()
        && (value == "0.0.0" || is_newer(value, "0.0.0"))
}

fn verify_manifest(
    bytes: &[u8],
    expected_id: &str,
    expected_version: &str,
) -> Result<(), InvalidPackage> {
    std::str::from_utf8(bytes).map_err(|_| InvalidPackage)?;
    let mut reader = Reader::from_reader(bytes);
    reader.config_mut().trim_text(true);
    let mut stack = Vec::new();
    let mut id = None;
    let mut version = None;
    let mut roots = 0;
    let mut namespace = None;
    let mut metadata_count = 0;
    let mut id_count = 0;
    let mut version_count = 0;
    loop {
        match reader.read_event().map_err(|_| InvalidPackage)? {
            Event::Decl(decl) => {
                if roots != 0
                    || decl
                        .encoding()
                        .transpose()
                        .map_err(|_| InvalidPackage)?
                        .is_some_and(|e| !e.eq_ignore_ascii_case(b"utf-8"))
                {
                    return Err(InvalidPackage);
                }
            }
            Event::Start(start) => {
                for attribute in start.attributes() {
                    let attribute = attribute.map_err(|_| InvalidPackage)?;
                    if attribute.key.as_ref() == b"xmlns" {
                        let value = attribute.value.into_owned();
                        if stack.is_empty() {
                            if !matches!(
                                value.as_slice(),
                                b"http://schemas.microsoft.com/packaging/2010/07/nuspec.xsd"
                                    | b"http://schemas.microsoft.com/packaging/2011/08/nuspec.xsd"
                                    | b"http://schemas.microsoft.com/packaging/2012/06/nuspec.xsd"
                                    | b"http://schemas.microsoft.com/packaging/2013/05/nuspec.xsd"
                            ) {
                                return Err(InvalidPackage);
                            }
                            namespace = Some(value);
                        } else if namespace.as_ref() != Some(&value) {
                            return Err(InvalidPackage);
                        }
                    }
                }
                if stack.len() >= 16 || start.name().as_ref().contains(&b':') {
                    return Err(InvalidPackage);
                }
                if stack.is_empty() {
                    roots += 1;
                    if roots != 1 || start.name().as_ref() != b"package" {
                        return Err(InvalidPackage);
                    }
                }
                if stack.len() == 1 && start.name().as_ref() == b"metadata" {
                    metadata_count += 1;
                    if metadata_count != 1 {
                        return Err(InvalidPackage);
                    }
                }
                if stack.len() == 2 && stack[1] == b"metadata" {
                    let count = match start.name().as_ref() {
                        b"id" => Some(&mut id_count),
                        b"version" => Some(&mut version_count),
                        _ => None,
                    };
                    if let Some(count) = count {
                        *count += 1;
                        if *count != 1 {
                            return Err(InvalidPackage);
                        }
                    }
                }
                if stack.len() >= 3
                    && stack[1] == b"metadata"
                    && (stack[2] == b"id" || stack[2] == b"version")
                {
                    return Err(InvalidPackage);
                }
                stack.push(start.name().as_ref().to_vec());
            }
            Event::End(end) => {
                if stack.pop().ok_or(InvalidPackage)? != end.name().as_ref() {
                    return Err(InvalidPackage);
                }
            }
            Event::Text(text) => {
                if stack.len() == 3 && stack[0] == b"package" && stack[1] == b"metadata" {
                    let target = match stack[2].as_slice() {
                        b"id" => Some(&mut id),
                        b"version" => Some(&mut version),
                        _ => None,
                    };
                    if let Some(target) = target {
                        if target.is_some() {
                            return Err(InvalidPackage);
                        }
                        *target = Some(text.decode().map_err(|_| InvalidPackage)?.into_owned());
                    }
                } else if stack.is_empty() {
                    return Err(InvalidPackage);
                }
            }
            Event::DocType(_) => return Err(InvalidPackage),
            Event::Empty(empty) => {
                if stack.is_empty()
                    || (stack.len() >= 3
                        && stack[1] == b"metadata"
                        && (stack[2] == b"id" || stack[2] == b"version"))
                    || (stack.len() == 1 && empty.name().as_ref() == b"metadata")
                    || (stack.len() == 2
                        && stack[1] == b"metadata"
                        && matches!(empty.name().as_ref(), b"id" | b"version"))
                {
                    return Err(InvalidPackage);
                }
            }
            Event::GeneralRef(_) | Event::CData(_) => {
                if stack.len() < 3
                    || (stack[1] == b"metadata" && (stack[2] == b"id" || stack[2] == b"version"))
                {
                    return Err(InvalidPackage);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if roots != 1
        || metadata_count != 1
        || id_count != 1
        || version_count != 1
        || !stack.is_empty()
        || id.as_deref() != Some(expected_id)
        || version.as_deref() != Some(expected_version)
    {
        return Err(InvalidPackage);
    }
    Ok(())
}

fn safe_zip_path(path: &str) -> bool {
    if path.is_empty()
        || path.len() > 1024
        || !path.is_ascii()
        || path.bytes().any(|c| c < 32 || c == 127)
        || path.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
        || path.starts_with('/')
    {
        return false;
    }
    path.strip_suffix('/')
        .unwrap_or(path)
        .split('/')
        .all(|part| {
            let stem = part.split('.').next().unwrap_or("").to_ascii_uppercase();
            !part.is_empty()
                && !matches!(part, "." | "..")
                && !part.ends_with([' ', '.'])
                && !matches!(
                    stem.as_str(),
                    "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
                )
                && !(stem.len() == 4
                    && (stem.starts_with("COM") || stem.starts_with("LPT"))
                    && matches!(stem.as_bytes()[3], b'1'..=b'9'))
        })
}

fn preflight_zip<R: Read + Seek>(input: &mut R, size: u64) -> Result<usize, InvalidPackage> {
    let tail_size = size.min(65_557) as usize;
    if tail_size < 22 {
        return Err(InvalidPackage);
    }
    input
        .seek(SeekFrom::End(-(tail_size as i64)))
        .map_err(|_| InvalidPackage)?;
    let mut tail = vec![0; tail_size];
    input.read_exact(&mut tail).map_err(|_| InvalidPackage)?;
    let offset = (0..=tail_size - 22)
        .rev()
        .find(|&offset| {
            &tail[offset..offset + 4] == b"PK\x05\x06"
                && offset + 22 + le16(&tail[offset + 20..]) as usize == tail_size
        })
        .ok_or(InvalidPackage)?;
    let end = &tail[offset..];
    let count = le16(&end[10..]) as usize;
    let central_size = le32(&end[12..]) as u64;
    let central_start = le32(&end[16..]) as u64;
    if le16(&end[4..]) != 0
        || le16(&end[6..]) != 0
        || le16(&end[8..]) as usize != count
        || count == 0
        || count > MAX_ENTRIES
        || central_size > 16 * 1024 * 1024
        || central_start.checked_add(central_size) != Some(size - tail_size as u64 + offset as u64)
    {
        return Err(InvalidPackage);
    }
    input
        .seek(SeekFrom::Start(central_start))
        .map_err(|_| InvalidPackage)?;
    let mut consumed = 0u64;
    let mut first_local = u32::MAX;
    for _ in 0..count {
        let mut header = [0; 46];
        input.read_exact(&mut header).map_err(|_| InvalidPackage)?;
        if &header[..4] != b"PK\x01\x02"
            || le16(&header[34..]) != 0
            || le32(&header[42..]) as u64 >= central_start
        {
            return Err(InvalidPackage);
        }
        first_local = first_local.min(le32(&header[42..]));
        let name = le16(&header[28..]) as u64;
        let extra = le16(&header[30..]) as u64;
        let comment = le16(&header[32..]) as u64;
        if name == 0 || name > 1024 {
            return Err(InvalidPackage);
        }
        consumed = consumed
            .checked_add(46 + name + extra + comment)
            .ok_or(InvalidPackage)?;
        if consumed > central_size {
            return Err(InvalidPackage);
        }
        input
            .seek(SeekFrom::Current((name + extra + comment) as i64))
            .map_err(|_| InvalidPackage)?;
    }
    if consumed != central_size || first_local != 0 {
        return Err(InvalidPackage);
    }
    input.rewind().map_err(|_| InvalidPackage)?;
    Ok(count)
}

fn le16(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}
fn le32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}
