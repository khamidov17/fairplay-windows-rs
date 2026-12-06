#[derive(Default)]
pub struct OfflineNavigation {
    armed: bool,
    navigation: Option<u64>,
}

impl OfflineNavigation {
    pub fn arm(&mut self) {
        self.armed = true;
        self.navigation = None;
    }

    pub fn starting(&mut self, uri: &str, id: u64, redirected: bool) -> bool {
        let expected = uri == "about:blank"
            || uri.starts_with("data:text/html,")
            || uri.starts_with("data:text/html;");
        if !self.armed || redirected || !expected {
            return false;
        }
        self.armed = false;
        self.navigation = Some(id);
        true
    }

    pub fn owns(&self, id: u64) -> bool {
        self.navigation == Some(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_string_navigation_accepts_data_uri_once_and_binds_completion() {
        let mut state = OfflineNavigation::default();
        assert!(!state.starting("data:text/html;base64,PHAgLz4=", 1, false));
        state.arm();
        assert!(state.starting("data:text/html;charset=utf-8;base64,PHAgLz4=", 2, false));
        assert!(state.owns(2));
        assert!(!state.owns(1));
        assert!(!state.starting("data:text/html,<script>bad()</script>", 3, false));
        assert!(!state.starting("about:blank", 4, false));
    }

    #[test]
    fn redirects_network_and_other_data_types_cannot_take_initial_slot() {
        let mut state = OfflineNavigation::default();
        state.arm();
        for uri in [
            "https://example.test/",
            "file:///test.html",
            "data:text/html-evil,body",
            "data:text/plain,body",
            "about:blank#fragment",
        ] {
            assert!(!state.starting(uri, 1, false));
        }
        assert!(!state.starting("data:text/html,body", 1, true));
        assert!(state.starting("about:blank", 2, false));
        assert!(state.owns(2));
    }
}
