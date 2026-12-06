use crate::api::{DialogId, Event, UiCommand, ViewId};
use crate::app::{App, button, notice_dialog};
use crate::lockctl::LockOwner;
use fp_core::draft::{self, Draft};
use std::collections::BTreeMap;
use std::time::Duration;

#[derive(Clone, PartialEq, Eq)]
struct Binding {
    view: ViewId,
    generation: u64,
    source: String,
}
struct Request {
    id: u64,
    binding: Binding,
    until: Duration,
    restore: bool,
}
#[derive(Default)]
pub(crate) struct DraftState {
    next: Duration,
    sequence: u64,
    request: Option<Request>,
    busy: bool,
    binding: Option<Binding>,
    scope: Option<String>,
    fields: Option<BTreeMap<String, String>>,
    pending: Option<Draft>,
    dialog: Option<DialogId>,
}

impl App {
    fn draft_binding(&self) -> Option<Binding> {
        if self.terminal()
            || self.lock_owner() != Some(LockOwner::Native)
            || !self.p.lock.is_locked()
        {
            return None;
        }
        let exam = self.oj.exam.as_ref()?;
        if exam.releasing || exam.session.on_hold() || exam.held_view {
            return None;
        }
        let view = self.views.get(&exam.active)?;
        if !view.ready || !exam.policy.university().allows_institution(&view.source) {
            return None;
        }
        Some(Binding {
            view: exam.active,
            generation: self.lock_generation(),
            source: view.source.clone(),
        })
    }
    pub(crate) fn draft_script_source(&self, view: ViewId, request: u64) -> Option<&str> {
        let active = self.drafts.request.as_ref()?;
        (active.id == request
            && active.binding.view == view
            && self.now() < active.until
            && self.draft_binding().as_ref() == Some(&active.binding))
        .then_some(active.binding.source.as_str())
    }
    pub(crate) fn draft_invalidate(&mut self) {
        let sequence = self.drafts.sequence.saturating_add(1);
        let busy = self.drafts.busy;
        if let Some(dialog) = self.drafts.dialog {
            self.dismiss(dialog);
        }
        self.drafts = DraftState {
            sequence,
            busy,
            ..Default::default()
        };
    }
    pub(crate) fn draft_tick(&mut self) {
        let binding = self.draft_binding();
        if self.drafts.binding != binding {
            self.draft_invalidate();
            self.drafts.binding = binding.clone();
            self.oj_toolbar();
        }
        let Some(binding) = binding else {
            return;
        };
        if self
            .drafts
            .request
            .as_ref()
            .is_some_and(|r| self.now() >= r.until)
        {
            self.drafts.request = None;
            self.oj_status(
                "Local draft could not be saved. Keep this page open.".into(),
                true,
            );
        }
        if self.drafts.busy
            || self.drafts.request.is_some()
            || self.drafts.dialog.is_some()
            || self.now() < self.drafts.next
        {
            return;
        }
        self.drafts.next = self.now() + Duration::from_secs(1);
        self.draft_script(binding, draft::COLLECT.to_owned(), false);
    }
    fn draft_script(&mut self, binding: Binding, script: String, restore: bool) {
        let Some(id) = self.drafts.sequence.checked_add(1) else {
            return;
        };
        self.drafts.sequence = id;
        let view = binding.view;
        self.drafts.request = Some(Request {
            id,
            binding,
            until: self.now() + Duration::from_secs(8),
            restore,
        });
        self.emit(UiCommand::ReadScript {
            view,
            request: id,
            script,
        });
    }
    pub(crate) fn draft_event(&mut self, event: &Event) {
        if let Event::ContentLoading { view }
        | Event::ViewFailed { view, .. }
        | Event::ProcessFailed { view, .. } = event
        {
            if self
                .drafts
                .binding
                .as_ref()
                .is_some_and(|b| b.view == *view)
            {
                self.draft_invalidate();
                self.oj_toolbar();
            }
            return;
        }
        let Event::ScriptResult {
            view,
            request,
            source,
            result,
        } = event
        else {
            return;
        };
        let Some(active) = self.drafts.request.as_ref() else {
            return;
        };
        if active.id != *request || active.binding.view != *view {
            return;
        }
        let active = self.drafts.request.take().unwrap();
        if self.now() >= active.until
            || self.draft_binding().as_ref() != Some(&active.binding)
            || *source != active.binding.source
        {
            return;
        }
        if active.restore {
            if result.as_deref() == Ok("true") {
                self.drafts.pending = None;
                self.drafts.fields = None;
                self.oj_status("Earlier draft recovered.".into(), false);
            } else {
                self.oj_status(
                    "The page changed. Open the matching question to recover.".into(),
                    true,
                );
            }
            self.oj_toolbar();
            return;
        }
        let parsed = result
            .as_ref()
            .map_err(|_| ())
            .and_then(|raw| Draft::capture(raw, source, self.p.clock.wall_ms()).map_err(|_| ()));
        match parsed {
            Ok(Some(draft)) => self.draft_snapshot(active.binding, draft),
            Ok(None) => {
                self.drafts.scope = None;
                self.drafts.fields = None;
                self.drafts.pending = None;
                self.oj_toolbar();
            }
            Err(()) => self.oj_status(
                "Local draft could not be saved. Keep this page open.".into(),
                true,
            ),
        }
    }
    fn draft_snapshot(&mut self, binding: Binding, draft: Draft) {
        let scope = draft.scope();
        if self.drafts.scope.as_ref() == Some(&scope)
            && (self.drafts.pending.is_some() || self.drafts.fields.as_ref() == Some(&draft.fields))
        {
            return;
        }
        let load = self.drafts.scope.as_ref() != Some(&scope);
        self.drafts.busy = true;
        let token = self.drafts.sequence;
        let stores = self.p.stores.clone();
        let now = self.p.clock.wall_ms();
        self.spawn(
            move || {
                let mut store = stores.drafts()?;
                let pending = if load {
                    store
                        .load(&scope, now)?
                        .filter(|old| old.fields != draft.fields)
                } else {
                    None
                };
                if pending.is_none() {
                    store.save(&draft)?;
                }
                Ok::<_, std::io::Error>((draft, pending))
            },
            move |app, result| {
                app.drafts.busy = false;
                if app.drafts.sequence != token || app.draft_binding().as_ref() != Some(&binding) {
                    return;
                }
                match result {
                    Ok((draft, pending)) => {
                        app.drafts.scope = Some(draft.scope());
                        app.drafts.fields = pending.is_none().then_some(draft.fields);
                        app.drafts.pending = pending;
                        app.oj_status(
                            if app.drafts.pending.is_some() {
                                "An earlier local draft is available."
                            } else {
                                "Draft saved on this PC"
                            }
                            .into(),
                            false,
                        );
                        app.oj_toolbar();
                    }
                    Err(_) => app.oj_status(
                        "Local draft could not be saved. Keep this page open.".into(),
                        true,
                    ),
                }
            },
        );
    }
    pub(crate) fn draft_available(&self) -> bool {
        self.drafts.pending.is_some()
            && self.draft_binding() == self.drafts.binding
            && self.drafts.binding.is_some()
    }
    pub(crate) fn draft_recover(&mut self) {
        if !self.draft_available()
            || self.drafts.dialog.is_some()
            || self.drafts.busy
            || self.drafts.request.is_some()
        {
            return;
        }
        let binding = self.drafts.binding.clone().unwrap();
        let draft = self.drafts.pending.clone().unwrap();
        let mut spec = notice_dialog(
            "Local draft",
            "Recover the earlier answer? Choose Keep current to keep the answer on the page.",
        );
        spec.buttons = vec![
            button("recover", "Recover"),
            button("keep", "Keep current"),
            button("cancel", "Cancel"),
        ];
        spec.default_button = Some("cancel".into());
        let id = self.ask(spec, move |app, result| {
            app.drafts.dialog = None;
            if app.draft_binding().as_ref() != Some(&binding)
                || app.drafts.pending.as_ref() != Some(&draft)
            {
                return;
            }
            match result.button.as_deref() {
                Some("keep") => {
                    app.drafts.pending = None;
                    app.drafts.fields = None;
                    app.oj_toolbar();
                }
                Some("recover") => {
                    if let Ok(script) = draft.restore_script() {
                        app.draft_script(binding, script, true);
                    }
                }
                _ => {}
            }
        });
        self.drafts.dialog = Some(id);
    }
}
