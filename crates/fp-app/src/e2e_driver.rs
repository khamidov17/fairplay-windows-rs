use crate::api::{Answer, Event, NavDecision, NavInfo, Query, ToolbarAction, UiCommand};
use crate::config::AppConfig;
use crate::ports::{LockHost, NetFailure};
use crate::testkit::{MemState, MemStores, Rig};
use fp_core::connect::scope::NavigationKind;
use fp_core::http::{ApiRequest, ApiResponse, Method};
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use zeroize::Zeroizing;

const LOGICAL_SERVER: &str = "https://app-fixture.invalid";
const MAX_LINE: u64 = 2 * 1024 * 1024;

fn read_json() -> io::Result<Option<Value>> {
    let mut line = String::new();
    let count = io::Read::take(io::stdin().lock(), MAX_LINE + 1).read_line(&mut line)?;
    if count == 0 {
        return Ok(None);
    }
    if count as u64 > MAX_LINE {
        return Err(io::Error::other("input too large"));
    }
    serde_json::from_str(&line)
        .map(Some)
        .map_err(|_| io::Error::other("invalid driver input"))
}

fn write_json(value: &Value) -> io::Result<()> {
    let mut output = io::stdout().lock();
    serde_json::to_writer(&mut output, value)?;
    output.write_all(b"\n")?;
    output.flush()
}

fn exchange(request: &ApiRequest) -> Result<ApiResponse, NetFailure> {
    let method = match request.method {
        Method::Get => "GET",
        Method::Head => "HEAD",
        Method::Post => "POST",
        Method::Put => "PUT",
        Method::Patch => "PATCH",
        Method::Delete => "DELETE",
    };
    let mut headers = serde_json::Map::new();
    if !request.bearer.is_empty() {
        headers.insert(
            "Authorization".to_owned(),
            json!(format!("Bearer {}", request.bearer.as_str())),
        );
    }
    if !request.session.is_empty() {
        headers.insert(
            "X-FairPlay-Session".to_owned(),
            json!(request.session.as_str()),
        );
    }
    headers.insert("X-FairPlay-Version".to_owned(), json!(request.version));
    headers.insert("X-FairPlay-Platform".to_owned(), json!("windows"));
    for (key, value) in &request.extra_headers {
        headers.insert(key.clone(), json!(value.as_str()));
    }
    write_json(&json!({"kind":"http", "request":{"method":method,"path":format!("/{}",request.endpoint),"headers":headers,"body":std::str::from_utf8(&request.body).map_err(|_| NetFailure::Refused)?}})).map_err(|_| NetFailure::Unreachable)?;
    let response = read_json()
        .map_err(|_| NetFailure::Unreachable)?
        .ok_or(NetFailure::Unreachable)?;
    if response["kind"] != "http-response" {
        return Err(NetFailure::Refused);
    }
    let status = response["status"]
        .as_u64()
        .and_then(|v| u16::try_from(v).ok())
        .ok_or(NetFailure::Unreachable)?;
    Ok(ApiResponse {
        status,
        body: Zeroizing::new(
            serde_json::to_vec(&response["body"]).map_err(|_| NetFailure::Refused)?,
        ),
        date: None,
        received_tick: Instant::now(),
        received_local_time: SystemTime::now(),
        retry_after: response["retry_after"].as_str().map(str::to_owned),
        etag: None,
    })
}

fn field<'a>(value: &'a Value, name: &str) -> io::Result<&'a str> {
    value[name]
        .as_str()
        .ok_or_else(|| io::Error::other("missing driver field"))
}

fn navigation_info(input: &Value) -> io::Result<NavInfo> {
    let kind = match input["navigation_kind"].as_str().unwrap_or("other") {
        "link" => NavigationKind::Link,
        "form" => NavigationKind::Form,
        "other" => NavigationKind::Other,
        "reload" => NavigationKind::Reload,
        "back-forward" => NavigationKind::BackForward,
        _ => return Err(io::Error::other("invalid navigation kind")),
    };
    Ok(NavInfo {
        kind,
        view: input["view"]
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .ok_or_else(|| io::Error::other("invalid navigation view"))?,
        nav_id: input["nav_id"]
            .as_u64()
            .ok_or_else(|| io::Error::other("invalid navigation identity"))?,
        url: field(input, "url")?.to_owned(),
        source: field(input, "source")?.to_owned(),
        user_initiated: input["user_initiated"].as_bool().unwrap_or(false),
        redirected: input["redirected"].as_bool().unwrap_or(false),
        method: input["method"].as_str().unwrap_or("GET").to_owned(),
        open_tabs: 1,
    })
}

fn snapshot(rig: &mut Rig) -> Value {
    let mut commands = Vec::new();
    let mut messages = Vec::new();
    for command in rig.take() {
        match command {
            UiCommand::OpenView { view, kind, profile } => commands.push(json!({"kind":"open","view":view,"view_kind":format!("{kind:?}"),"profile":format!("{profile:?}")})),
            UiCommand::RunScript { view, script } => {
                if let Some(detail) = script
                    .strip_prefix(
                        "window.dispatchEvent(new CustomEvent('proctora-native', { detail: ",
                    )
                    .and_then(|s| s.strip_suffix(" }));"))
                    && let Ok(value) = serde_json::from_str::<Value>(detail)
                {
                    messages.push(value);
                }
                commands.push(json!({"kind":"script","view":view}));
            }
            UiCommand::Navigate { view, url } => {
                commands.push(json!({"kind":"navigate","view":view,"url":url}))
            }
            UiCommand::ShowStart { .. } => commands.push(json!({"kind":"start"})),
            UiCommand::SetToolbar(state) => commands.push(json!({"kind":"toolbar","mode":format!("{:?}",state.mode),"time":state.time_text,"status":state.status})),
            UiCommand::CloseView { view, wipe } => {
                commands.push(json!({"kind":"close","view":view,"wipe":wipe}))
            }
            UiCommand::ClearSiteData { view, .. } => {
                commands.push(json!({"kind":"clear","view":view}))
            }
            UiCommand::CoverView { view, text } => {
                commands.push(json!({"kind":"cover","view":view,"text":text}))
            }
            UiCommand::Notice { text, error } => {
                commands.push(json!({"kind":"notice","text":text,"error":error}))
            }
            UiCommand::Log { channel, text } => {
                commands.push(json!({"kind":"log","channel":channel,"text":text}))
            }
            _ => {}
        }
    }
    let dialogs: Vec<_> = rig.dialogs.iter().map(|(id,spec)| json!({"id":id,"kind":format!("{:?}",spec.kind),"title":spec.title,"body":spec.body,"buttons":spec.buttons.iter().map(|button| json!({"id":button.id,"label":button.label})).collect::<Vec<_>>()})).collect();
    let views: Vec<_> = rig.app.views.iter().map(|(view, info)| json!({"id":view,"kind":format!("{:?}",info.kind),"ready":info.ready,"source":info.source})).collect();
    let stores = rig.stores.0.lock().unwrap();
    let files = rig
        .state
        .0
        .lock()
        .unwrap()
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    json!({"kind":"result", "connect_deadline":rig.app.connect_deadline(), "locked":rig.lock.is_locked(),"owner":format!("{:?}",rig.app.lock_owner()),"quit":rig.app.quit_code(),"commands":commands,"messages":messages,"dialogs":dialogs,"views":views,"files":files,"sealed":rig.app.srv.sealed.len(),"pending":stores.pending.len(),"outbox":stores.outbox.pending(),"offline_key":rig.app.srv.managed.as_ref().is_some_and(|session|session.offline_key().is_some()),"lock_calls":rig.lock.calls(),"logical_server":LOGICAL_SERVER,"storage":"simulated-in-memory","effects":"simulated","signed_verdicts":rig.app.cfg.require_signed_verdicts()})
}

pub fn run() -> io::Result<()> {
    let mut rig: Option<Rig> = None;
    while let Some(input) = read_json()? {
        let command = field(&input, "command")?;
        let mut navigation_allowed = None;
        if command == "init" {
            let config = json!({"ServerUrl":LOGICAL_SERVER,"AppKey":field(&input,"key")?,"Pins":["AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="],"RequireSignedVerdicts":true,"NativeExitPublicKey":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=","NativeLockSigningPublicKey":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=","WatchdogSha256":"0".repeat(64)}).to_string();
            let config = Arc::new(
                AppConfig::release(Some(&config))
                    .map_err(|_| io::Error::other("invalid test config"))?,
            );
            let mut next = Rig::with_config(config, MemState::default(), MemStores::default());
            next.clock.set_wall_ms(
                input["wall_ms"]
                    .as_i64()
                    .ok_or_else(|| io::Error::other("missing clock"))?,
            );
            next.net.on(|request| Some(exchange(request)));
            next.app.start();
            next.pump();
            rig = Some(next);
        } else {
            let rig = rig
                .as_mut()
                .ok_or_else(|| io::Error::other("driver not initialized"))?;
            if let Some(now) = input["wall_ms"].as_i64() {
                rig.clock.set_wall_ms(now);
            }
            match command {
                "server-page" => {
                    let view = rig.app.server_view();
                    rig.pump();
                    rig.send(Event::ViewReady { view });
                    rig.send(Event::SourceChanged {
                        view,
                        url: format!("{LOGICAL_SERVER}/student"),
                    });
                    rig.send(Event::PageMessage {
                        view,
                        source: format!("{LOGICAL_SERVER}/student"),
                        json: json!({"action":"hello"}).to_string(),
                    });
                }
                "page" => {
                    let view = input["view"]
                        .as_u64()
                        .and_then(|v| u32::try_from(v).ok())
                        .ok_or_else(|| io::Error::other("missing view"))?;
                    let source = input["source"].as_str().unwrap_or(LOGICAL_SERVER);
                    rig.send(Event::PageMessage {
                        view,
                        source: source.to_owned(),
                        json: input["message"].to_string(),
                    });
                }
                "navigation" => {
                    let info = navigation_info(&input)?;
                    let view = info.view;
                    navigation_allowed = Some(matches!(
                        rig.app.query(view, &Query::Navigation(info)),
                        Answer::Nav(NavDecision::Allow)
                    ));
                    rig.pump();
                }
                "navigation-completed" => {
                    let info = navigation_info(&input)?;
                    rig.send(Event::NavigationCompleted {
                        view: info.view,
                        nav_id: info.nav_id,
                        ok: input["ok"].as_bool().unwrap_or(true),
                        url: info.url,
                        http_status: Some(200),
                    });
                }
                "site-open" => rig.send(Event::Toolbar(ToolbarAction::Address(
                    field(&input, "url")?.to_owned(),
                ))),
                "home" => rig.send(Event::Toolbar(ToolbarAction::Home)),
                "site-response" => {
                    let view = input["view"]
                        .as_u64()
                        .and_then(|v| u32::try_from(v).ok())
                        .ok_or_else(|| io::Error::other("missing view"))?;
                    let page = field(&input, "page")?.to_owned();
                    let http = page.starts_with("http://");
                    rig.send(Event::MainFrameResponse {
                        view,
                        challenge_header: Some(field(&input, "challenge")?.to_owned()),
                        url: page,
                        http,
                    });
                }
                "connect" => {
                    let page = url::Url::parse(field(&input, "page")?)
                        .map_err(|_| io::Error::other("invalid page"))?;
                    rig.app
                        .connect_begin(field(&input, "challenge")?.to_owned(), page);
                    rig.pump();
                }
                "prelock-app" => {
                    let present = input["present"]
                        .as_bool()
                        .ok_or_else(|| io::Error::other("missing simulated app flag"))?;
                    rig.lock.0.lock().unwrap().apps = if present {
                        vec![fp_core::polite::AppInWay {
                            id: fp_core::process_consent::ProcessId {
                                pid: 100,
                                started_ticks: 1,
                            },
                            name: "Simulated fixture app".into(),
                        }]
                    } else {
                        Vec::new()
                    };
                }
                "dialog" => {
                    if rig.dialogs.is_empty() {
                        return Err(io::Error::other("no dialog"));
                    }
                    rig.answer_with(field(&input, "button")?, input["text"].as_str(), &[]);
                }
                "button" => rig.send(Event::Toolbar(ToolbarAction::Button(
                    field(&input, "button")?.to_owned(),
                ))),
                "tick" => {
                    let delta = input["millis"]
                        .as_u64()
                        .filter(|v| *v <= 120_000)
                        .ok_or_else(|| io::Error::other("invalid tick"))?;
                    rig.clock.advance(Duration::from_millis(delta));
                    if let Some(now) = input["wall_ms"].as_i64() {
                        rig.clock.set_wall_ms(now);
                    }
                    rig.send(Event::Tick);
                }
                "offline" => {
                    let offline = input["offline"]
                        .as_bool()
                        .ok_or_else(|| io::Error::other("missing offline flag"))?;
                    rig.net.set_offline(offline);
                    rig.send(Event::NetworkChanged {
                        available: !offline,
                    });
                }
                "event" => rig.send(Event::GuardEvent {
                    kind: field(&input, "event")?.to_owned(),
                    detail: field(&input, "detail")?.to_owned(),
                }),
                "close" => rig.send(Event::CloseRequested),
                "inspect" => {}
                _ => return Err(io::Error::other("unknown driver command")),
            }
        }
        let rig = rig.as_mut().unwrap();
        for _ in 0..32 {
            let pending = rig.app.views.values().filter(|view| !view.ready).count();
            if pending == 0 {
                break;
            }
            rig.ready_views();
        }
        let mut result = snapshot(rig);
        if let Some(allowed) = navigation_allowed {
            result["navigation_allowed"] = json!(allowed);
        }
        write_json(&result)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_fixture_preserves_identity_source_method_and_provenance() {
        let input = json!({"view":7,"nav_id":19,"url":"https://api-a.duosecurity.com/auth","source":"https://shib.oit.duke.edu/idp","navigation_kind":"form","method":"POST","redirected":true,"user_initiated":true});
        let info = navigation_info(&input).unwrap();
        assert_eq!((info.view, info.nav_id), (7, 19));
        assert_eq!(info.source, "https://shib.oit.duke.edu/idp");
        assert_eq!(info.url, "https://api-a.duosecurity.com/auth");
        assert_eq!(info.kind, NavigationKind::Form);
        assert_eq!(info.method, "POST");
        assert!(info.redirected && info.user_initiated);
        for (field, value) in [
            ("view", json!(u64::MAX)),
            ("nav_id", json!(-1)),
            ("source", Value::Null),
            ("navigation_kind", json!("invalid")),
        ] {
            let mut bad = input.clone();
            bad[field] = value;
            assert!(navigation_info(&bad).is_err());
        }
    }
}
