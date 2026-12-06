use crate::api::*;
use crate::app::{App, button};
use crate::oj::Tab;
use fp_core::native_trust::ContextState;
use fp_modes::TabKind;
use fp_modes::open_book::{self, MAX_TABS};
use std::collections::BTreeMap;
use url::Url;

#[derive(Default)]
pub(crate) struct References {
    pub pending: BTreeMap<ViewId, (String, Url)>,
    pub automatic: BTreeMap<ViewId, (String, Url)>,
    pub titles: BTreeMap<ViewId, String>,
    deferred: bool,
    picker: Option<DialogId>,
}

impl App {
    pub(crate) fn oj_reconcile_references(&mut self) {
        if !self.oj_owns_lock() {
            return;
        }
        let Some(exam) = self.oj.exam.as_mut() else {
            return;
        };
        let session = exam
            .session
            .accepted_context()
            .filter(|context| {
                context.context().state() == ContextState::Active && !context.context().on_hold()
            })
            .and_then(|_| exam.session.binding())
            .map(|binding| binding.session.clone());
        if session.is_none() {
            exam.policy.open_book_reset();
            exam.references.pending.clear();
            exam.references.deferred = false;
            if exam.session.on_hold() {
                exam.policy.set_references(&[], 0, None);
            }
            self.oj_close_forbidden_tabs();
            self.oj_toolbar();
            return;
        }
        if !exam.references.pending.is_empty() {
            exam.references.deferred = true;
            self.oj_toolbar();
            return;
        }
        let shown: Vec<String> = exam
            .tabs
            .iter()
            .filter_map(|(view, tab)| {
                self.views
                    .get(view)
                    .map(|info| info.source.as_str())
                    .filter(|source| !source.is_empty() && *source != "about:blank")
                    .or(tab.requested.as_deref())
                    .map(str::to_owned)
            })
            .collect();
        let shown: Vec<&str> = shown.iter().map(String::as_str).collect();
        let pages = exam
            .policy
            .open_book_next(session.as_deref(), &shown, exam.tabs.len());
        let session = session.unwrap_or_default();
        for page in pages {
            let box_tab = self
                .oj
                .exam
                .as_ref()
                .is_some_and(|exam| exam.policy.is_box_start(page.as_str()));
            self.oj_create_reference(
                page.as_str(),
                box_tab,
                false,
                Some((session.clone(), page.clone())),
            );
        }
        self.oj_toolbar();
    }

    pub(crate) fn oj_create_reference(
        &mut self,
        url: &str,
        box_tab: bool,
        activate: bool,
        automatic: Option<(String, Url)>,
    ) -> Option<ViewId> {
        if !self.oj_owns_lock()
            || self.oj.exam.as_ref().is_none_or(|exam| {
                exam.session.on_hold()
                    || exam.tabs.len() >= MAX_TABS
                    || !(exam.policy.university().allows(url)
                        || (box_tab && exam.policy.university().allows_box_sign_in(url)))
            })
        {
            return None;
        }
        let view = self.open_view(ViewKind::OjNative, ProfileKind::University);
        if let Some(exam) = self.oj.exam.as_mut() {
            exam.tabs.insert(
                view,
                Tab {
                    kind: if box_tab {
                        TabKind::Box
                    } else {
                        TabKind::Reference
                    },
                    requested: Some(url.to_owned()),
                },
            );
            if let Ok(page) = Url::parse(url) {
                exam.references.titles.insert(view, open_book::label(&page));
            }
            if let Some(automatic) = automatic {
                exam.references.automatic.insert(view, automatic.clone());
                exam.references.pending.insert(view, automatic);
            }
        }
        self.view_command(
            view,
            UiCommand::Navigate {
                view,
                url: url.to_owned(),
            },
        );
        if activate {
            self.oj_show_tab(view);
        }
        Some(view)
    }

    pub(crate) fn oj_reference_event(&mut self, event: &Event) {
        match event {
            Event::ViewReady { view } => {
                if let Some(exam) = self.oj.exam.as_mut()
                    && let Some((session, page)) = exam.references.pending.remove(view)
                    && exam
                        .session
                        .binding()
                        .is_some_and(|binding| binding.session == session)
                    && !exam.session.on_hold()
                    && exam.policy.university().allows(page.as_str())
                {
                    exam.policy.open_book_opened(&session, &page);
                }
                self.oj_reference_deferred();
            }
            Event::ViewFailed { view, .. } => {
                if let Some(exam) = self.oj.exam.as_mut() {
                    exam.references.pending.remove(view);
                    if let Some((session, page)) = exam.references.automatic.remove(view) {
                        exam.policy.open_book_failed(&session, &page);
                    }
                }
            }
            Event::ProcessFailed { view, .. } => {
                if let Some(exam) = self.oj.exam.as_mut() {
                    exam.references.pending.remove(view);
                }
            }
            Event::TitleChanged { view, title } => {
                if let Some(exam) = self.oj.exam.as_mut()
                    && exam.tabs.contains_key(view)
                    && *view != exam.main
                {
                    let title: String =
                        title.chars().filter(|c| !c.is_control()).take(60).collect();
                    if !title.trim().is_empty() {
                        exam.references.titles.insert(*view, title);
                        self.oj_toolbar();
                    }
                }
            }
            Event::ViewCloseRequested { view } => self.oj_drop_tab(*view),
            _ => {}
        }
    }

    pub(crate) fn oj_reference_deferred(&mut self) {
        let pending = self.oj.exam.as_mut().is_some_and(|exam| {
            if exam.references.pending.is_empty() && exam.references.deferred {
                exam.references.deferred = false;
                true
            } else {
                false
            }
        });
        if pending {
            self.oj_reconcile_references();
        }
    }

    pub(crate) fn oj_reference_menu(&mut self) {
        if !self.oj_owns_lock() {
            return;
        }
        let Some(exam) = self.oj.exam.as_ref() else {
            return;
        };
        if exam.session.on_hold()
            || exam
                .references
                .picker
                .is_some_and(|id| self.dialog_open(id))
        {
            return;
        }
        let pages = exam.policy.open_book_menu();
        if pages.is_empty() {
            return;
        }
        let items = pages
            .iter()
            .enumerate()
            .map(|(index, (_, label))| button(&index.to_string(), label))
            .collect();
        let generation = self.lock_generation();
        let id = self.ask_menu("Allowed websites".into(), items, move |app, result| {
            if let Some(exam) = app.oj.exam.as_mut() {
                exam.references.picker = None;
            }
            if !app.oj_owns_lock() || app.lock_generation() != generation {
                return;
            }
            let Some(index) = result.button.and_then(|value| value.parse::<usize>().ok()) else {
                return;
            };
            let Some((page, _)) = pages.get(index) else {
                return;
            };
            let Some(exam) = app.oj.exam.as_ref() else {
                return;
            };
            if exam.session.on_hold()
                || !exam
                    .policy
                    .open_book_menu()
                    .iter()
                    .any(|(current, _)| current == page)
            {
                return;
            }
            let existing = exam.tabs.iter().find_map(|(view, tab)| {
                let shown = app
                    .views
                    .get(view)
                    .map(|info| info.source.as_str())
                    .filter(|source| !source.is_empty() && *source != "about:blank")
                    .or(tab.requested.as_deref())?;
                Url::parse(shown)
                    .ok()
                    .filter(|shown| open_book::matches(page, shown))
                    .map(|_| *view)
            });
            if let Some(view) = existing {
                app.oj_show_tab(view);
            } else {
                let box_tab = exam.policy.is_box_start(page.as_str());
                app.oj_create_reference(page.as_str(), box_tab, true, None);
            }
        });
        if let Some(exam) = self.oj.exam.as_mut() {
            exam.references.picker = Some(id);
        }
    }
}
