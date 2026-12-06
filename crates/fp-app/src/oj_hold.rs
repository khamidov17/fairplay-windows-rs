use crate::api::{ProfileKind, UiCommand, ViewKind};
use crate::app::App;
use crate::oj::Tab;
use fp_modes::TabKind;

pub(crate) const HOLD_TEXT: &str =
    "Session on hold. Your instructor can unlock and reopen your exam.";

impl App {
    pub(crate) fn oj_apply_hold(&mut self) {
        if !self.oj_owns_lock() {
            return;
        }
        let Some(exam) = self.oj.exam.as_ref() else {
            return;
        };
        let hold = exam.session.on_hold();
        if hold == exam.held_view {
            return;
        }
        self.draft_invalidate();
        if hold {
            self.oj_vpn_end(false);
            let old = self
                .oj
                .exam
                .as_ref()
                .map(|exam| exam.tabs.keys().copied().collect::<Vec<_>>())
                .unwrap_or_default();
            for view in old {
                self.view_command(view, UiCommand::StopLoading { view });
                self.close_view(view, false);
            }
            let view = self.open_view(ViewKind::OjNative, ProfileKind::University);
            if let Some(exam) = self.oj.exam.as_mut() {
                exam.tabs.clear();
                exam.tabs.insert(
                    view,
                    Tab {
                        kind: TabKind::Main,
                        requested: None,
                    },
                );
                exam.main = view;
                exam.active = view;
                exam.held_view = true;
                exam.references.pending.clear();
                exam.references.automatic.clear();
                exam.references.titles.clear();
                exam.policy.set_references(&[], 0, None);
                exam.policy.open_book_reset();
            }
            self.view_command(view, UiCommand::ShowView { view });
            self.view_command(
                view,
                UiCommand::CoverView {
                    view,
                    text: Some(HOLD_TEXT.into()),
                },
            );
        } else {
            let Some(exam) = self.oj.exam.as_mut() else {
                return;
            };
            exam.held_view = false;
            let view = exam.main;
            let url = exam.policy.university().start().to_string();
            if let Some(tab) = exam.tabs.get_mut(&view) {
                tab.requested = Some(url.clone());
            }
            self.view_command(view, UiCommand::CoverView { view, text: None });
            self.view_command(view, UiCommand::ShowView { view });
            self.view_command(view, UiCommand::Navigate { view, url });
        }
        self.oj_toolbar();
    }
}
