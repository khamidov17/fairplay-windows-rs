use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

pub const MAX_PLAIN: usize = 5_000_000;
pub const MAX_CIPHER: usize = 6_000_000;
pub const COLLECT: &str = r#"(()=>{const w=document.querySelector('#workspace[data-mode="exam"],#workspace[data-mode="assignment"]');if(!w||!w.dataset.nativeUser||!w.dataset.contextId||!w.dataset.problem||w.dataset.isFile==='1')return null;const fields=Object.create(null);for(const el of w.querySelectorAll('textarea[name="source"],textarea[name="answer"],input[name^="fb_"],textarea[name^="fb_"],input[name^="blank_"],textarea[name^="blank_"],input[type="radio"],input[type="checkbox"],select[name="language"]')){if(!el.name||el.type==='password')continue;const choice=el.type==='radio'||el.type==='checkbox';fields[choice?el.name+':'+el.value:el.name]=choice?String(el.checked):el.value;}return Object.keys(fields).length?{origin:location.origin,user:w.dataset.nativeUser,context:w.dataset.contextId,problem:w.dataset.problem,fields}:null;})()"#;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Draft {
    pub origin: String,
    pub user: String,
    pub context: String,
    pub problem: String,
    pub fields: BTreeMap<String, String>,
    pub saved_at: String,
}

pub trait Store: Send {
    fn load(&mut self, scope: &str, now_ms: i64) -> io::Result<Option<Draft>>;
    fn save(&mut self, draft: &Draft) -> io::Result<()>;
}

fn invalid() -> io::Error {
    io::Error::other("invalid local draft")
}

fn dotnet_string(value: &str) -> String {
    let mut out = String::from("\"");
    for unit in value.encode_utf16() {
        match unit {
            8 => out.push_str("\\b"),
            9 => out.push_str("\\t"),
            10 => out.push_str("\\n"),
            12 => out.push_str("\\f"),
            13 => out.push_str("\\r"),
            92 => out.push_str("\\\\"),
            32..=126 if !matches!(unit, 34 | 38 | 39 | 43 | 60 | 62 | 96) => {
                out.push(char::from_u32(unit as u32).unwrap())
            }
            _ => out.push_str(&format!("\\u{unit:04X}")),
        }
    }
    out.push('"');
    out
}

pub fn entropy(scope: &str) -> [u8; 32] {
    Sha256::digest(scope.as_bytes()).into()
}
pub fn filename(scope: &str) -> String {
    format!("{}.bin", hex::encode_upper(entropy(scope)))
}

impl Draft {
    pub fn scope(&self) -> String {
        format!(
            "[{}]",
            [&self.origin, &self.user, &self.context, &self.problem]
                .into_iter()
                .map(|s| dotnet_string(s))
                .collect::<Vec<_>>()
                .join(",")
        )
    }
    pub fn validate(&self) -> io::Result<()> {
        if self.fields.len() > 500
            || [&self.origin, &self.user, &self.context, &self.problem]
                .iter()
                .any(|s| s.is_empty() || s.encode_utf16().count() > 2048)
        {
            return Err(invalid());
        }
        if serde_json::to_vec(self).map_err(|_| invalid())?.len() > MAX_PLAIN {
            return Err(invalid());
        }
        OffsetDateTime::parse(&self.saved_at, &Rfc3339).map_err(|_| invalid())?;
        Ok(())
    }
    pub fn valid_at(&self, scope: &str, now_ms: i64) -> bool {
        self.validate().is_ok()
            && self.scope() == scope
            && OffsetDateTime::parse(&self.saved_at, &Rfc3339).is_ok_and(|t| {
                let saved = t.unix_timestamp_nanos() / 1_000_000;
                saved <= i128::from(now_ms) + 60_000 && saved > i128::from(now_ms) - 604_800_000
            })
    }
    pub fn capture(raw: &str, source: &str, now_ms: i64) -> io::Result<Option<Self>> {
        if raw.len() > MAX_PLAIN {
            return Err(invalid());
        }
        #[derive(Deserialize)]
        struct Capture {
            origin: String,
            user: String,
            context: String,
            problem: String,
            fields: BTreeMap<String, String>,
        }
        let Some(c): Option<Capture> = serde_json::from_str(raw).map_err(|_| invalid())? else {
            return Ok(None);
        };
        let origin = url::Url::parse(source)
            .map_err(|_| invalid())?
            .origin()
            .ascii_serialization();
        if c.origin != origin {
            return Err(invalid());
        }
        let draft = Self {
            origin: c.origin,
            user: c.user,
            context: c.context,
            problem: c.problem,
            fields: c.fields,
            saved_at: OffsetDateTime::from_unix_timestamp_nanos(i128::from(now_ms) * 1_000_000)
                .map_err(|_| invalid())?
                .format(&Rfc3339)
                .map_err(|_| invalid())?,
        };
        draft.validate()?;
        Ok(Some(draft))
    }
    pub fn restore_script(&self) -> io::Result<String> {
        self.validate()?;
        let value = serde_json::json!({"origin":self.origin,"user":self.user,"context":self.context,"problem":self.problem,"fields":self.fields});
        Ok(format!(
            "(()=>{{const d={value};const w=document.querySelector('#workspace');if(!w||location.origin!==d.origin||w.dataset.nativeUser!==d.user||w.dataset.contextId!==d.context||w.dataset.problem!==d.problem)return false;window.dispatchEvent(new CustomEvent('fairplay-restore-draft',{{detail:d.fields}}));return true;}})()"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn draft() -> Draft {
        Draft::capture(r#"{"origin":"https://example.test","user":"学生+<>&'`\"😀","context":"1","problem":"2","fields":{"answer":"x"}}"#, "https://example.test/problem", 0).unwrap().unwrap()
    }
    #[test]
    fn source_scope_matches_dotnet_utf16_escaping() {
        let d = draft();
        assert_eq!(
            d.scope(),
            r#"["https://example.test","\u5B66\u751F\u002B\u003C\u003E\u0026\u0027\u0060\u0022\uD83D\uDE00","1","2"]"#
        );
        assert_eq!(filename(&d.scope()).len(), 68);
        assert!(d.valid_at(&d.scope(), 0));
        assert!(!d.valid_at("other", 0));
    }
    #[test]
    fn age_limits_are_exact_and_future_drafts_bounded() {
        let d = draft();
        assert!(d.valid_at(&d.scope(), -60_000));
        assert!(!d.valid_at(&d.scope(), -60_001));
        assert!(d.valid_at(&d.scope(), 604_799_999));
        assert!(!d.valid_at(&d.scope(), 604_800_000));
    }
    #[test]
    fn capture_rejects_origin_substitution_malformed_or_oversized_fields() {
        assert!(
            Draft::capture("null", "https://example.test", 0)
                .unwrap()
                .is_none()
        );
        assert!(Draft::capture("{}", "https://example.test", 0).is_err());
        let mut d = draft();
        d.fields = (0..501).map(|n| (n.to_string(), String::new())).collect();
        assert!(d.validate().is_err());
        d.fields.clear();
        d.user = "😀".repeat(1025);
        assert!(d.validate().is_err());
        let raw =
            r#"{"origin":"https://evil.test","user":"a","context":"1","problem":"1","fields":{}}"#;
        assert!(Draft::capture(raw, "https://example.test", 0).is_err());
    }
    #[test]
    fn recovery_uses_encoded_data_and_checks_every_scope_binding() {
        let mut d = draft();
        d.fields.insert("answer".into(), "\";evil()".into());
        let script = d.restore_script().unwrap();
        assert!(script.contains("location.origin!==d.origin"));
        assert!(script.contains("w.dataset.problem!==d.problem"));
        assert!(script.contains("\\\";evil()"));
        assert!(COLLECT.contains("el.type==='password'"));
        assert!(COLLECT.contains("w.dataset.isFile==='1'"));
    }
}
