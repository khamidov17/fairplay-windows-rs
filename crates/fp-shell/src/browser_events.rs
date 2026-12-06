use serde_json::Value;

pub const MAX_BRIDGE_BYTES: usize = 1024 * 1024;

pub fn bridge_message(raw: &str) -> Option<String> {
    if raw.len() > MAX_BRIDGE_BYTES {
        return None;
    }
    match serde_json::from_str::<Value>(raw).ok()? {
        Value::Object(_) => Some(raw.into()),
        Value::String(inner)
            if inner.len() <= MAX_BRIDGE_BYTES
                && serde_json::from_str::<Value>(&inner).is_ok_and(|value| value.is_object()) =>
        {
            Some(inner)
        }
        _ => None,
    }
}

pub fn navigation_method<'a>(headers: impl IntoIterator<Item = &'a str>) -> &'static str {
    if headers.into_iter().any(|name| {
        name.eq_ignore_ascii_case("content-type") || name.eq_ignore_ascii_case("origin")
    }) {
        "POST"
    } else {
        "GET"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_bridge_and_embedded_page_string_messages_are_supported() {
        let object = r#"{"action":"lock","attempt_id":"123"}"#;
        assert_eq!(bridge_message(object).as_deref(), Some(object));
        assert_eq!(
            bridge_message(&serde_json::to_string(object).unwrap()).as_deref(),
            Some(object)
        );
        assert_eq!(
            bridge_message(r#"{"t":"ready"}"#).as_deref(),
            Some(r#"{"t":"ready"}"#)
        );
    }

    #[test]
    fn nested_encodings_non_objects_and_oversized_bridge_messages_are_refused() {
        for value in ["null", "[]", "true", "23", r#""bad""#, r#""[]""#, r#"{"#] {
            assert!(bridge_message(value).is_none());
        }
        let object = r#"{"action":"unlock"}"#;
        let encoded = serde_json::to_string(&serde_json::to_string(object).unwrap()).unwrap();
        assert!(bridge_message(&encoded).is_none());
        assert!(
            bridge_message(&format!("{{\"x\":\"{}\"}}", "x".repeat(MAX_BRIDGE_BYTES))).is_none()
        );
    }

    #[test]
    fn sign_in_posts_are_inferred_from_the_current_navigation_headers() {
        assert_eq!(navigation_method(["Accept", "Origin"]), "POST");
        assert_eq!(navigation_method(["content-TYPE"]), "POST");
        assert_eq!(navigation_method(["Accept", "X-Origin"]), "GET");
        assert_eq!(navigation_method([]), "GET");
    }
}
