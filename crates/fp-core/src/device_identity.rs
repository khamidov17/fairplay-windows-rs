use crate::crypto::{device, signing};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

pub const LEGACY_UNTIL_UNIX: i64 = 1_801_353_600;
pub const UNAVAILABLE_EVENT: &str = "device_key_unavailable";
pub const MAX_RECORD_BYTES: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdentityError {
    Invalid,
    Unavailable,
    Corrupt,
    NotDurable,
    Mismatch,
}

pub fn derive_v2(secret: &[u8], machine_id: &str) -> Result<String, IdentityError> {
    if secret.len() != 32 || machine_id.is_empty() || machine_id.len() > 4096 {
        return Err(IdentityError::Invalid);
    }
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).map_err(|_| IdentityError::Invalid)?;
    mac.update(b"fairplay-device-v2|");
    mac.update(machine_id.as_bytes());
    Ok(hex::encode(&mac.finalize().into_bytes()[..16]))
}

pub fn parse_legacy_id(bytes: &[u8]) -> Result<String, IdentityError> {
    if bytes.len() > 1024 {
        return Err(IdentityError::Corrupt);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| IdentityError::Corrupt)?;
    let id = text.strip_prefix('\u{feff}').unwrap_or(text).trim();
    if !signing::is_safe_token(id, 8, 64) {
        return Err(IdentityError::Corrupt);
    }
    Ok(id.into())
}

pub trait LegacyStore {
    fn read_id(&mut self) -> Result<Option<String>, IdentityError>;
    fn has_bound_stamp(&mut self) -> Result<bool, IdentityError>;
    fn persist_id(&mut self, id: &str) -> Result<(), IdentityError>;
    fn persist_stamp(&mut self) -> Result<(), IdentityError>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    PublicKey,
    MachineBound,
    Legacy,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Resolution {
    pub id: String,
    pub origin: Origin,
    pub legacy_fallback: bool,
}

impl std::fmt::Debug for Resolution {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Resolution")
            .field("origin", &self.origin)
            .field("legacy_fallback", &self.legacy_fallback)
            .finish_non_exhaustive()
    }
}

pub fn resolve_legacy(
    store: &mut impl LegacyStore,
    derived: Option<&str>,
    fresh_plain: &str,
    now_unix: i64,
) -> Result<Resolution, IdentityError> {
    let existing = store.read_id()?;
    if existing
        .as_deref()
        .is_some_and(|id| !signing::is_safe_token(id, 8, 64))
    {
        return Err(IdentityError::Corrupt);
    }
    let Some(derived) = derived else {
        let id = if let Some(existing) = existing {
            existing
        } else {
            if !signing::is_safe_token(fresh_plain, 8, 64) {
                return Err(IdentityError::Invalid);
            }
            store.persist_id(fresh_plain)?;
            if store.read_id()?.as_deref() != Some(fresh_plain) {
                return Err(IdentityError::NotDurable);
            }
            fresh_plain.into()
        };
        return Ok(Resolution {
            id,
            origin: Origin::Legacy,
            legacy_fallback: false,
        });
    };
    if !lower_hex(derived, 32) {
        return Err(IdentityError::Invalid);
    }
    let stamped = store.has_bound_stamp()?;
    if existing.as_deref() == Some(derived) && stamped {
        return Ok(Resolution {
            id: derived.into(),
            origin: Origin::MachineBound,
            legacy_fallback: false,
        });
    }
    if store.persist_id(derived).is_err() {
        if !stamped
            && now_unix < LEGACY_UNTIL_UNIX
            && let Some(existing) = existing.filter(|existing| existing != derived)
            && store.read_id()?.as_deref() == Some(&existing)
        {
            return Ok(Resolution {
                id: existing,
                origin: Origin::Legacy,
                legacy_fallback: true,
            });
        }
        return Err(IdentityError::NotDurable);
    }
    if store.read_id()?.as_deref() != Some(derived) {
        return Err(IdentityError::NotDurable);
    }
    let _ = store.persist_stamp();
    Ok(Resolution {
        id: derived.into(),
        origin: Origin::MachineBound,
        legacy_fallback: false,
    })
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdentityRecord {
    version: u8,
    id: String,
    origin: Origin,
    key_id: Option<String>,
}

impl std::fmt::Debug for IdentityRecord {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("IdentityRecord")
            .field("version", &self.version)
            .field("origin", &self.origin)
            .field("has_key", &self.key_id.is_some())
            .finish_non_exhaustive()
    }
}

impl IdentityRecord {
    pub fn new(id: String, origin: Origin, key_id: Option<String>) -> Result<Self, IdentityError> {
        let record = Self {
            version: 1,
            id,
            origin,
            key_id,
        };
        record.validate()?;
        Ok(record)
    }

    fn validate(&self) -> Result<(), IdentityError> {
        if self.version != 1
            || !signing::is_safe_token(&self.id, 8, 64)
            || self.key_id.as_deref().is_some_and(|id| !lower_hex(id, 40))
            || (self.origin == Origin::PublicKey && self.key_id.as_deref() != Some(&self.id))
            || (self.origin == Origin::MachineBound && !lower_hex(&self.id, 32))
        {
            return Err(IdentityError::Corrupt);
        }
        Ok(())
    }

    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn origin(&self) -> Origin {
        self.origin
    }
    pub fn key_id(&self) -> Option<&str> {
        self.key_id.as_deref()
    }

    pub fn bind_public_key(&mut self, public: &[u8]) -> Result<(), IdentityError> {
        let derived = device::derive_id(public).map_err(|_| IdentityError::Invalid)?;
        if self.key_id.as_ref().is_some_and(|old| old != &derived) {
            return Err(IdentityError::Mismatch);
        }
        self.key_id = Some(derived);
        self.validate()
    }

    pub fn encode(&self) -> Result<Vec<u8>, IdentityError> {
        self.validate()?;
        serde_json::to_vec(self).map_err(|_| IdentityError::Invalid)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, IdentityError> {
        if bytes.len() > MAX_RECORD_BYTES {
            return Err(IdentityError::Corrupt);
        }
        let record: Self = serde_json::from_slice(bytes).map_err(|_| IdentityError::Corrupt)?;
        record.validate()?;
        Ok(record)
    }
}

fn lower_hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
