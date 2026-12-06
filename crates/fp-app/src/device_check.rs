use crate::api::{DialogKind, DialogSpec};
use crate::app::{App, button, notice_dialog};
use crate::config::APP_VERSION;
use crate::ports::{DeviceDiagnostics, DisplayFacts, NetFailure};
use fp_core::http::{ApiRequest, ApiResponse, Method};
use fp_lockdown::process_guard::PreflightApps;
use serde_json::{Value, json};

pub(crate) struct Observation {
    pub(crate) facts: DeviceDiagnostics,
    pub(crate) displays: DisplayFacts,
    pub(crate) apps: PreflightApps,
    pub(crate) webview: bool,
    pub(crate) battery: Option<u8>,
    pub(crate) screen: Option<(bool, String)>,
    pub(crate) separate: bool,
    pub(crate) development: bool,
}

fn item(id: &str, state: &str, title: impl Into<String>, detail: impl Into<String>) -> Value {
    json!({"id": id, "state": state, "title": title.into(), "detail": detail.into()})
}

pub(crate) fn local_items(observed: Observation) -> Vec<Value> {
    let Observation {
        facts,
        displays,
        apps,
        webview,
        battery,
        screen,
        separate,
        development,
    } = observed;
    let windows = match facts.windows {
        Some((major, build)) if major >= 10 && build >= 22000 => {
            item("windows", "ok", format!("Windows 11 (build {build})"), "")
        }
        Some((major, build)) if major >= 10 && build >= 19045 => item(
            "windows",
            "warn",
            format!("Windows 10 (build {build})"),
            "Update to Windows 11 if you can.",
        ),
        Some((_, build)) => item(
            "windows",
            "fail",
            format!("Windows build {build} is too old"),
            "Update Windows (Settings > Windows Update).",
        ),
        None => item(
            "windows",
            "fail",
            "Windows version could not be checked",
            "Run this check again.",
        ),
    };
    let mut items = vec![
        windows,
        item(
            "webview2",
            if webview { "ok" } else { "fail" },
            if webview {
                "Page engine installed"
            } else {
                "Microsoft Edge WebView2 is missing"
            },
            if webview {
                ""
            } else {
                "Install the Evergreen WebView2 Runtime from Microsoft."
            },
        ),
    ];
    if !separate {
        items.push(item(
            "examscreen",
            "warn",
            "Separate exam screen is turned off",
            "Allowed in a development build only.",
        ));
    } else if let Some((ok, detail)) = screen {
        items.push(item(
            "examscreen",
            if ok { "ok" } else { "fail" },
            if ok {
                "The exam screen opens on this PC"
            } else {
                "The exam screen could not open"
            },
            detail,
        ));
    }
    if separate && !items.iter().any(|item| item["id"] == "examscreen") {
        items.push(item(
            "examscreen",
            "warn",
            "Exam screen check was skipped",
            "Another FairPlay operation may be running. Check again when FairPlay is idle.",
        ));
    }
    items.push(item(
        "display",
        if displays.count == 1 && !displays.mirrored {
            "ok"
        } else {
            "fail"
        },
        if displays.mirrored {
            "Screen is mirrored / duplicated".into()
        } else {
            format!("{} screen(s)", displays.count)
        },
        "Use one screen for the exam.",
    ));
    if displays.remote || !displays.console {
        items.push(item(
            "remote",
            "fail",
            "This PC is being used remotely",
            "Run the exam at the computer itself.",
        ));
    }
    match facts.vm {
        Ok(Some(detail)) => items.push(item(
            "vm",
            if development { "info" } else { "fail" },
            "Virtual machine detected",
            if development {
                "Allowed in this test build only.".into()
            } else {
                detail
            },
        )),
        Err(detail) => items.push(item(
            "vm",
            "fail",
            "Virtual machine check unavailable",
            detail,
        )),
        Ok(None) => {}
    }
    if apps.blocked.is_empty() {
        items.push(item("apps", "ok", "No blocked apps running", ""));
    } else {
        items.push(item(
            "apps",
            "warn",
            format!(
                "Close these before the exam: {}",
                apps.blocked
                    .iter()
                    .take(6)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            "Save your work before the exam starts.",
        ));
    }
    if let Some(ime) = facts.ime {
        items.push(item(
            "ime",
            "warn",
            format!("Third-party keyboard ({ime}) is running"),
            "Switch to a Microsoft keyboard for the exam.",
        ));
    }
    if let Some(vpn) = facts.vpn {
        items.push(item(
            "vpn",
            "info",
            format!("VPN connected: {vpn}"),
            "Keep it on if your campus requires it.",
        ));
    }
    if let Some(bytes) = facts.free_bytes {
        let mb = bytes / (1024 * 1024);
        items.push(item(
            "disk",
            if mb >= 500 { "ok" } else { "fail" },
            format!("{mb} MB free"),
            if mb >= 500 {
                ""
            } else {
                "Free at least 500 MB."
            },
        ));
    }
    if let Some(percent) = battery.filter(|percent| *percent <= 100) {
        items.push(item(
            "battery",
            if percent >= 50 || facts.plugged {
                "ok"
            } else {
                "warn"
            },
            format!(
                "Battery {percent}%{}",
                if facts.plugged { ", charging" } else { "" }
            ),
            if percent >= 50 || facts.plugged {
                ""
            } else {
                "Charge fully before the exam, or sit near a socket."
            },
        ));
    }
    items.push(item(
        "policy",
        "info",
        format!("Machine policy: {}", facts.machine_policy),
        "",
    ));
    items
}

impl App {
    pub(crate) fn native_device_check(&mut self) {
        if self.srv.check_busy || self.lock_held() || self.p.lock.is_previewing() {
            return;
        }
        let mut waiting = notice_dialog(
            "Check this PC",
            "Checking this PC… The separate exam screen check can take up to a minute.",
        );
        waiting.kind = DialogKind::DeviceCheck;
        waiting.buttons = vec![button("close", "Close")];
        waiting.default_button = Some("close".into());
        let dialog = self.ask(waiting, |_, _| {});
        self.device_check(move |app, items| {
            if !app.dialog_open(dialog) {
                return;
            }
            app.dismiss(dialog);
            if !app.lock_held() && !app.p.lock.is_previewing() {
                app.device_check_report(items);
            }
        });
    }

    fn device_check_report(&mut self, items: Vec<Value>) {
        let body = report_text(&items, self.cfg.server_url().host_str().unwrap_or_default());
        self.ask(
            DialogSpec {
                kind: DialogKind::DeviceCheck,
                title: "FairPlay — Check this PC".into(),
                body,
                buttons: vec![
                    button("again", "Check again"),
                    button("copy", "Copy report"),
                    button("close", "Close"),
                ],
                default_button: Some("close".into()),
                input: None,
                checks: Vec::new(),
                countdown_seconds: None,
            },
            |app, result| {
                if result.button.as_deref() == Some("again") {
                    app.native_device_check();
                }
            },
        );
    }

    pub(crate) fn server_device_check(&mut self) {
        self.device_check(|app, items| {
            let ok = items.iter().all(|item| item["state"] != "fail");
            app.server_send(json!({"type":"deviceCheck", "platform":"windows", "version":APP_VERSION, "ok":ok, "items":items}));
        });
    }

    fn device_check(&mut self, then: impl FnOnce(&mut App, Vec<Value>) + Send + 'static) {
        if self.srv.check_busy {
            return;
        }
        self.srv.check_busy = true;
        let system = self.p.system.clone();
        let lock = self.p.lock.clone();
        let development = self.cfg.is_dev();
        let separate = fp_lockdown::exam_desktop::separate_desktop_enabled(
            development,
            if development {
                std::env::var("FAIRPLAY_SEPARATE_DESKTOP").ok()
            } else {
                None
            }
            .as_deref(),
        );
        let test_screen = !self.lock_held() && !self.p.lock.is_previewing() && separate;
        self.spawn(
            move || {
                let screen = if test_screen && !lock.is_locked() && !lock.is_previewing() {
                    system.exam_screen_test()
                } else {
                    None
                };
                local_items(Observation {
                    facts: system.diagnostics(),
                    displays: system.displays(),
                    apps: lock.preflight_apps(),
                    webview: system.webview2_present(),
                    battery: system.battery_percent(),
                    screen,
                    separate,
                    development,
                })
            },
            move |app, mut items| {
                let request = ApiRequest::new(Method::Get, "api/health", APP_VERSION);
                app.http(request, move |app, response| {
                    app.srv.check_busy = false;
                    append_server_items(
                        &mut items,
                        &response,
                        app.p.clock.skew_seconds(),
                        app.cfg.server_url().host_str().unwrap_or_default(),
                    );
                    then(app, items);
                });
            },
        );
    }
}

pub(crate) fn append_server_items(
    items: &mut Vec<Value>,
    response: &Result<ApiResponse, NetFailure>,
    skew: Option<i64>,
    host: &str,
) {
    let reachable = response.as_ref().is_ok_and(ApiResponse::ok);
    let minimum = response
        .as_ref()
        .ok()
        .filter(|response| response.ok())
        .and_then(|response| response.json())
        .and_then(|body| {
            body.get("min_app_version")
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
    items.push(item(
        "server",
        if reachable { "ok" } else { "fail" },
        if reachable {
            "Exam server reachable"
        } else {
            "Cannot reach the exam server"
        },
        host,
    ));
    items.push(match skew {
        Some(skew) if skew.unsigned_abs() > 120 => item(
            "clock",
            "info",
            format!("The PC clock is {} min off", skew.unsigned_abs() / 60),
            "FairPlay uses the exam server's time, so this does not stop your exam.",
        ),
        Some(_) => item("clock", "ok", "Clock is correct", ""),
        None => item(
            "clock",
            "info",
            "Clock not checked",
            "The server clock has not been received.",
        ),
    });
    items.push(match minimum {
        Some(minimum) if fp_core::update::is_newer(&minimum, APP_VERSION) => item(
            "version",
            "fail",
            format!("FairPlay {APP_VERSION} is too old (need {minimum})"),
            "Install the latest FairPlay.",
        ),
        Some(_) => item(
            "version",
            "ok",
            format!("FairPlay {APP_VERSION} is up to date"),
            "",
        ),
        None => item("version", "info", format!("FairPlay {APP_VERSION}"), ""),
    });
}

pub(crate) fn report_text(items: &[Value], host: &str) -> String {
    let summary = if items.iter().any(|item| item["state"] == "fail") {
        "Fix the failed items before exam day."
    } else if items
        .iter()
        .any(|item| item["id"] == "examscreen" && item["state"] != "ok")
    {
        "The exam screen has not been confirmed. Check again when FairPlay is idle."
    } else {
        "This PC is ready for the exam."
    };
    let mut text = format!("FairPlay {APP_VERSION} · server {host}\r\n{summary}\r\n\r\n");
    for item in items {
        let state = item["state"].as_str().unwrap_or("info");
        let title = item["title"].as_str().unwrap_or_default();
        let detail = item["detail"].as_str().unwrap_or_default();
        text.push_str(&format!("[{state}] {title}\r\n"));
        if !detail.is_empty() {
            text.push_str(&format!("  {detail}\r\n"));
        }
    }
    text.chars().filter(|ch| *ch != '\0').take(32_000).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{Event, UiCommand};
    use crate::ports::SystemHost;
    use crate::testkit::{FakeSystem, Rig, SERVER, reply};
    use std::sync::{Arc, atomic::Ordering};

    fn observation() -> Observation {
        let system = FakeSystem::default();
        Observation {
            facts: system.diagnostics(),
            displays: system.displays(),
            apps: PreflightApps::default(),
            webview: true,
            battery: Some(80),
            screen: Some((true, String::new())),
            separate: true,
            development: false,
        }
    }

    fn state(items: &[Value], id: &str) -> Option<String> {
        items
            .iter()
            .find(|item| item["id"] == id)
            .and_then(|item| item["state"].as_str())
            .map(str::to_owned)
    }

    fn page(rig: &mut Rig) -> crate::api::ViewId {
        let view = rig.app.server_view();
        rig.pump();
        rig.send(Event::ViewReady { view });
        rig.send(Event::SourceChanged {
            view,
            url: format!("{SERVER}/student"),
        });
        rig.send(Event::PageMessage {
            view,
            source: format!("{SERVER}/student"),
            json: json!({"action":"hello"}).to_string(),
        });
        view
    }

    fn message(rig: &mut Rig, view: crate::api::ViewId, action: &str) {
        rig.send(Event::PageMessage {
            view,
            source: format!("{SERVER}/student"),
            json: json!({"action":action}).to_string(),
        });
    }

    fn payload(rig: &Rig, kind: &str) -> Value {
        rig.commands
            .iter()
            .rev()
            .find_map(|command| {
                let UiCommand::RunScript { script, .. } = command else {
                    return None;
                };
                let raw = script.split_once("{ detail: ")?.1.strip_suffix(" }));")?;
                let body: Value = serde_json::from_str(raw).ok()?;
                (body["type"] == kind).then_some(body)
            })
            .expect("bridge response")
    }

    #[test]
    fn start_card_runs_full_check_and_recheck_without_starting_lockdown() {
        let mut rig = Rig::new();
        let system = Arc::new(FakeSystem::default());
        rig.app.p.system = system.clone();
        rig.net.when("api/health", |_| {
            reply(200, json!({"min_app_version":"99.0.0"}))
        });
        rig.app.site_show_start(None);
        rig.send(Event::Toolbar(crate::api::ToolbarAction::StartCard(
            "check".into(),
        )));
        let (_, report) = rig.dialogs.back().expect("full report");
        assert_eq!(report.kind, DialogKind::DeviceCheck);
        assert!(report.body.contains("[fail] FairPlay"));
        assert!(report.body.contains("[ok] Windows 11"));
        assert!(report.body.contains("Exam server reachable"));
        assert!(report.buttons.iter().any(|button| button.id == "copy"));
        assert_eq!(rig.net.seen_to("api/health").len(), 1);
        rig.answer("again");
        assert_eq!(rig.net.seen_to("api/health").len(), 2);
        assert_eq!(system.desktop_tests.load(Ordering::SeqCst), 2);
        assert_eq!(rig.lock.count("quit_apps"), 0);
        assert_eq!(rig.lock.count("lock"), 0);
        assert_eq!(rig.dialogs.len(), 1);
    }

    #[test]
    fn closing_a_running_check_never_reopens_its_results() {
        let mut rig = Rig::new();
        rig.app.native_device_check();
        let (id, _) = rig
            .app
            .take_output()
            .commands
            .into_iter()
            .find_map(|command| match command {
                UiCommand::ShowDialog { id, spec } => Some((id, spec)),
                _ => None,
            })
            .unwrap();
        rig.app.handle(Event::DialogResult {
            id,
            result: crate::api::DialogResult {
                button: None,
                text: None,
                checked: Vec::new(),
            },
        });
        rig.pump();
        assert!(!rig.saw(|command| matches!(command, UiCommand::ShowDialog { .. })));
        assert!(!rig.app.srv.check_busy);
    }

    #[test]
    fn duplicate_native_checks_and_locked_or_previewed_entry_are_refused() {
        let mut rig = Rig::new();
        rig.app.native_device_check();
        rig.app.native_device_check();
        rig.pump();
        assert_eq!(rig.net.seen_to("api/health").len(), 1);
        for preview in [false, true] {
            let mut rig = Rig::new();
            if preview {
                rig.lock.0.lock().unwrap().previewing = true;
            } else {
                rig.lock.0.lock().unwrap().locked = true;
            }
            rig.app.native_device_check();
            rig.pump();
            assert!(rig.net.seen_to("api/health").is_empty());
            assert!(rig.dialogs.is_empty());
        }
    }

    #[test]
    fn text_report_is_bounded_unicode_and_includes_failure_detail() {
        let items = vec![item("disk", "fail", "Disk full", "Free at least 500 MB.")];
        let report = report_text(&items, "exam.example");
        assert!(report.contains("Fix the failed items"));
        assert!(report.contains("[fail] Disk full\r\n  Free at least 500 MB."));
        let report = report_text(&[item("x", "info", "中".repeat(40_000), "\0")], "test");
        assert_eq!(report.chars().count(), 32_000);
        assert!(!report.contains('\0'));
    }

    #[test]
    fn missing_engine_or_skipped_screen_never_reports_confirmed_readiness() {
        let mut missing = observation();
        missing.webview = false;
        let items = local_items(missing);
        assert_eq!(state(&items, "webview2").as_deref(), Some("fail"));
        assert!(report_text(&items, "test").contains("Fix the failed items"));
        let mut skipped = observation();
        skipped.screen = None;
        let items = local_items(skipped);
        assert_eq!(state(&items, "examscreen").as_deref(), Some("warn"));
        assert!(report_text(&items, "test").contains("has not been confirmed"));
    }

    #[test]
    fn failed_http_health_response_is_reported_as_failure() {
        let mut rig = Rig::new();
        let view = page(&mut rig);
        rig.net.when("api/health", |_| {
            reply(503, json!({"min_app_version":"99.0.0"}))
        });
        message(&mut rig, view, "checkDevice");
        let body = payload(&rig, "deviceCheck");
        assert_eq!(body["ok"], false);
        assert_eq!(
            state(body["items"].as_array().unwrap(), "server").as_deref(),
            Some("fail")
        );
        assert_eq!(
            state(body["items"].as_array().unwrap(), "version").as_deref(),
            Some("info")
        );
    }

    #[test]
    fn windows_disk_and_battery_thresholds_match_the_source() {
        for (version, expected) in [
            (None, "fail"),
            (Some((10, 19044)), "fail"),
            (Some((10, 19045)), "warn"),
            (Some((10, 22000)), "ok"),
        ] {
            let mut observed = observation();
            observed.facts.windows = version;
            assert_eq!(
                state(&local_items(observed), "windows").as_deref(),
                Some(expected)
            );
        }
        for (mb, expected) in [(499, "fail"), (500, "ok")] {
            let mut observed = observation();
            observed.facts.free_bytes = Some(mb * 1024 * 1024);
            assert_eq!(
                state(&local_items(observed), "disk").as_deref(),
                Some(expected)
            );
        }
        for (battery, plugged, expected) in
            [(49, false, "warn"), (50, false, "ok"), (1, true, "ok")]
        {
            let mut observed = observation();
            observed.battery = Some(battery);
            observed.facts.plugged = plugged;
            assert_eq!(
                state(&local_items(observed), "battery").as_deref(),
                Some(expected)
            );
        }
    }

    #[test]
    fn failed_vm_probe_is_never_a_healthy_physical_machine() {
        for development in [false, true] {
            let mut observed = observation();
            observed.development = development;
            observed.facts.vm = Err("read denied".into());
            assert_eq!(state(&local_items(observed), "vm").as_deref(), Some("fail"));
            let mut observed = observation();
            observed.development = development;
            observed.facts.vm = Ok(Some("VMware".into()));
            assert_eq!(
                state(&local_items(observed), "vm").as_deref(),
                Some(if development { "info" } else { "fail" })
            );
        }
    }

    #[test]
    fn device_check_uses_the_real_api_port_and_skips_desktop_test_while_locked() {
        for locked in [false, true] {
            let mut rig = Rig::new();
            let system = Arc::new(FakeSystem::default());
            rig.app.p.system = system.clone();
            let view = page(&mut rig);
            rig.lock.0.lock().unwrap().locked = locked;
            rig.net.when("api/health", |_| {
                reply(200, json!({"min_app_version":"99.0.0"}))
            });
            message(&mut rig, view, "checkDevice");
            let body = payload(&rig, "deviceCheck");
            assert_eq!(body["ok"], false);
            assert_eq!(
                state(body["items"].as_array().unwrap(), "version").as_deref(),
                Some("fail")
            );
            assert_eq!(
                system.desktop_tests.load(Ordering::SeqCst),
                usize::from(!locked)
            );
            assert_eq!(rig.net.seen_to("api/health").len(), 1);
            assert_eq!(rig.lock.count("quit_apps"), 0);
        }
    }

    #[test]
    fn unreachable_server_is_reported_without_a_plaintext_retry() {
        let mut rig = Rig::new();
        let view = page(&mut rig);
        rig.net.set_offline(true);
        message(&mut rig, view, "checkDevice");
        let body = payload(&rig, "deviceCheck");
        assert_eq!(body["ok"], false);
        assert_eq!(
            state(body["items"].as_array().unwrap(), "server").as_deref(),
            Some("fail")
        );
        assert_eq!(rig.net.seen_to("api/health").len(), 1);
    }

    #[test]
    fn preflight_reports_vm_and_foreign_denied_apps_without_network_or_effects() {
        let mut rig = Rig::new();
        let system = Arc::new(FakeSystem::default());
        system.diagnostics.lock().unwrap().vm = Ok(Some("VMware".into()));
        rig.app.p.system = system.clone();
        rig.lock.0.lock().unwrap().preflight.foreign = vec!["Remote control".into()];
        let view = page(&mut rig);
        rig.net.clear_log();
        message(&mut rig, view, "preflight");
        let body = payload(&rig, "preflight");
        let problems = body["problems"].as_array().unwrap();
        assert!(
            problems
                .iter()
                .any(|problem| problem.as_str().unwrap().contains("virtual machine"))
        );
        assert!(problems.iter().any(|problem| {
            problem
                .as_str()
                .unwrap()
                .contains("another Windows account")
        }));
        assert!(rig.net.seen().is_empty());
        assert_eq!(system.desktop_tests.load(Ordering::SeqCst), 0);
        assert_eq!(rig.lock.count("quit_apps"), 0);
    }
}
