use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};

pub const RECORD_FILE: &str = "homework-remember.json";
pub const ENTROPY_FILE: &str = "homework-remember.key";
pub const LEGACY_ENTROPY: &[u8] = b"FairPlay.homeworkRemember.v1";
pub const MAX_RECORD_BYTES: usize = 65_536;
pub const MAX_TOKEN_CHARS: usize = 4096;
pub const MAX_NAME_CHARS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidRecord;

pub struct Record {
    pub name: String,
    pub cipher: Vec<u8>,
    pub version: u32,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Wire {
    name: String,
    data: String,
    #[serde(default, rename = "V")]
    version: u32,
}

pub fn decode(bytes: &[u8]) -> Result<Record, InvalidRecord> {
    if bytes.len() > MAX_RECORD_BYTES {
        return Err(InvalidRecord);
    }
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    let wire: Wire = serde_json::from_slice(bytes).map_err(|_| InvalidRecord)?;
    if wire.name.encode_utf16().count() > MAX_NAME_CHARS || wire.data.is_empty() {
        return Err(InvalidRecord);
    }
    let cipher = STANDARD.decode(wire.data).map_err(|_| InvalidRecord)?;
    if cipher.is_empty() || cipher.len() > 32_768 {
        return Err(InvalidRecord);
    }
    Ok(Record {
        name: wire.name,
        cipher,
        version: wire.version,
    })
}

pub fn encode(name: &str, cipher: &[u8]) -> Result<Vec<u8>, InvalidRecord> {
    if name.encode_utf16().count() > MAX_NAME_CHARS || cipher.is_empty() || cipher.len() > 32_768 {
        return Err(InvalidRecord);
    }
    serde_json::to_vec(&Wire {
        name: name.into(),
        data: STANDARD.encode(cipher),
        version: 2,
    })
    .map_err(|_| InvalidRecord)
}

pub fn valid_token(token: &str) -> bool {
    !token.is_empty() && token.encode_utf16().count() <= MAX_TOKEN_CHARS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_dotnet_names_versions_base64_and_legacy_entropy() {
        assert_eq!(
            encode("Student", &[0, 1, 255]).unwrap(),
            br#"{"Name":"Student","Data":"AAH/","V":2}"#
        );
        for (text, version) in [
            (r#"{"Name":"学生","Data":"AQI="}"#, 0),
            (r#"{"Name":"学生","Data":"AQI=","V":1}"#, 1),
            (r#"{"Name":"学生","Data":"AQI=","V":2}"#, 2),
        ] {
            let item = decode(text.as_bytes()).unwrap();
            assert_eq!(item.name, "学生");
            assert_eq!(item.cipher, [1, 2]);
            assert_eq!(item.version, version);
        }
        assert_eq!(LEGACY_ENTROPY, b"FairPlay.homeworkRemember.v1");
    }

    #[test]
    fn malformed_and_oversized_records_are_refused() {
        for text in [
            r#"{"name":"lower","Data":"AQI="}"#,
            r#"{"Name":null,"Data":"AQI="}"#,
            r#"{"Name":"a","Data":"!"}"#,
            r#"{"Name":"a","Data":""}"#,
            r#"{"Name":"a","Data":"AQI=","V":-1}"#,
        ] {
            assert!(decode(text.as_bytes()).is_err());
        }
        assert!(decode(&vec![0; MAX_RECORD_BYTES + 1]).is_err());
        assert!(encode(&"中".repeat(201), &[1]).is_err());
        assert!(encode("test", &vec![0; 32_769]).is_err());
        assert!(!valid_token(""));
        assert!(valid_token(&"中".repeat(4096)));
        assert!(!valid_token(&"中".repeat(4097)));
        assert!(valid_token(&"😀".repeat(2048)));
        assert!(!valid_token(&"😀".repeat(2049)));
        assert!(encode(&"😀".repeat(100), &[1]).is_ok());
        assert!(encode(&"😀".repeat(101), &[1]).is_err());
    }

    #[test]
    fn file_read_text_bom_and_additional_fields_are_compatible() {
        let mut bytes = vec![0xef, 0xbb, 0xbf];
        bytes.extend_from_slice(br#"{"Name":"a","Data":"AQI=","V":2,"extra":true}"#);
        assert_eq!(decode(&bytes).unwrap().cipher, [1, 2]);
    }
}
