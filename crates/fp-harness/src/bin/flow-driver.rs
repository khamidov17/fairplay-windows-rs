//! Headless exam-flow driver: the real logic crates (fp-core, fp-session, fp-update) behind a JSON-lines pipe, with every
//! Win32 effect left out. A Python runner (`tools/e2e-all.py`) carries the bytes to and from a real FairPlay server over
//! plain HTTP or certificate-verified HTTPS and feeds each answer back here. Nothing here opens a socket.
//!
//! Flows: DKU OJ native lock and exit code (`native-*`), generic external exam quit sheet and gentle leave (`generic-*`),
//! the update check and staging (`update-*`, the only commands that ask the runner for bytes while they run) and the
//! pinned-certificate decision (`tls-decide`).
#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{self, BufRead, Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use fp_core::config::CertificatePins;
use fp_core::connect::generic::{Action, Setup, SiteState, student_site_state};
use fp_core::crypto::native_exit::{self, ServerSecretRequest, SignedVerifierReply, new_lock_id};
use fp_core::native_lock::{
    AttemptResult, Monotonic, NativeExitEngine, NativeLockState, NativeLockStore, StoreError,
};
use fp_core::native_schedule::{Kind as PollKind, PollPlan};
use fp_core::native_trust::{NativeSession, Request, VerifierTrust, verify_live};
use fp_core::transport_policy::{CertificateEvidence, TlsDecision, pinned_tls_decision};
use fp_core::update::UpdateContext;
use fp_session::generic_flow::{
    FlowEffect, FlowTimer, GenericExamConfig, GenericExamFlow, recover_interrupted_leave,
};
use fp_session::leave::{FileLeaveMarkerStore, LeaveEffect, LeaveMarkerStore, QuitChoice};
use fp_session::release::decide as release_decide;
use fp_update::check::{ApiReply, ApiSource, CheckEnv, CheckResult, Found, check_for_update};
use fp_update::download::{ByteSource, Opened, Options, Sleeper, SourceError};
use fp_update::paths::{KnownFolders, Layout};
use fp_update::stage::{PlainDirs, download_and_stage};
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

const MAX_LINE: u64 = 4 * 1024 * 1024;
const MAX_COMMANDS: usize = 20_000;

#[derive(Deserialize)]
#[serde(tag = "command", rename_all = "kebab-case", deny_unknown_fields)]
enum Command {
    NativeInit {
        device_id: String,
        app_key: String,
        signing_public: String,
        oj_public: String,
        now_ms: i64,
    },
    NativeRegister,
    NativeRegistered {
        status: u16,
        body: Value,
        boot: String,
    },
    NativeClaim {
        contest: String,
    },
    NativeAccept {
        envelope: String,
        now_s: i64,
        #[serde(default)]
        joining: bool,
    },
    NativeAttempt {
        code: String,
        now_ms: i64,
        mono_s: f64,
        boot: String,
        now_s: i64,
    },
    NativePoll {
        now_s: f64,
        #[serde(default)]
        renewed: bool,
    },
    NativeState,
    GenericOpen {
        body: Value,
        from_first_screen: bool,
        attempt_id: String,
        hosts: Vec<String>,
        marker: PathBuf,
        #[serde(default)]
        auto_quit_seconds: Option<u64>,
    },
    GenericQuit,
    GenericKeepWorking,
    GenericSheet {
        choice: String,
    },
    GenericFinishPage {
        url: String,
    },
    GenericDeadline,
    GenericDeadlineMoved,
    GenericHandInChecked {
        confirmed: bool,
    },
    GenericSignedHandIn,
    GenericTimer {
        timer: String,
    },
    GenericWipeDone,
    GenericAbort,
    GenericDispose,
    GenericInspect,
    GenericRecover {
        marker: PathBuf,
    },
    GenericRecoveredTimer,
    GenericRecoveredWipeDone,
    UpdateCheck {
        root: PathBuf,
        server: String,
        current: String,
        #[serde(default)]
        installed: bool,
        #[serde(default)]
        locked: bool,
        #[serde(default)]
        exam_bound: bool,
    },
    UpdateStage {
        root: PathBuf,
        current: String,
    },
    TlsDecide {
        pins: Vec<String>,
        leaf: String,
        chain: Vec<String>,
        anchors: Vec<String>,
        hostname_matches: bool,
        platform_trusted: bool,
    },
    SetupFor {
        body: Value,
        from_first_screen: bool,
    },
    SiteState {
        status: Option<u16>,
        body: Option<Value>,
        signed_in: bool,
    },
}

#[derive(Clone, Default)]
struct SharedState(Arc<Mutex<Option<NativeLockState>>>);

impl NativeLockStore for SharedState {
    fn load(&mut self) -> Result<Option<NativeLockState>, StoreError> {
        self.0.lock().map(|s| s.clone()).map_err(|_| StoreError)
    }
    fn save(&mut self, state: NativeLockState) -> Result<(), StoreError> {
        *self.0.lock().map_err(|_| StoreError)? = Some(state);
        Ok(())
    }
}

struct Native {
    device: String,
    app_key: String,
    signing_public: [u8; 32],
    oj_public: [u8; 32],
    lock_id: String,
    store: SharedState,
    engine: NativeExitEngine<SharedState>,
    session: NativeSession,
    request: Option<Request>,
    plan: PollPlan,
}

type Failure = String;

fn fail<E: std::fmt::Debug>(error: E) -> Failure {
    format!("{error:?}")
}

fn decode32(value: &str) -> Result<[u8; 32], Failure> {
    STANDARD
        .decode(value)
        .map_err(fail)?
        .try_into()
        .map_err(|_| "InvalidKey".to_owned())
}

/// The runner does the I/O; a blocking update command asks it for each answer it needs, over the same pipe.
struct Io {
    reader: Box<dyn BufRead>,
    writer: Box<dyn Write>,
}

impl Io {
    fn ask(&mut self, need: Value) -> Result<Value, Failure> {
        serde_json::to_writer(&mut self.writer, &need).map_err(fail)?;
        writeln!(self.writer).map_err(fail)?;
        self.writer.flush().map_err(fail)?;
        let mut line = Vec::new();
        let read = (&mut self.reader)
            .take(MAX_LINE + 1)
            .read_until(b'\n', &mut line)
            .map_err(fail)?;
        if read == 0 || read as u64 > MAX_LINE {
            return Err("RunnerGone".into());
        }
        serde_json::from_slice(&line).map_err(fail)
    }
}

struct Runner<'a>(&'a RefCell<Io>);

impl ApiSource for Runner<'_> {
    fn get(&self, path: &str, if_none_match: Option<&str>) -> Option<ApiReply> {
        let answer = self
            .0
            .borrow_mut()
            .ask(json!({"need":"api","path":path,"if_none_match":if_none_match}))
            .ok()?;
        if answer.is_null() {
            return None;
        }
        Some(ApiReply {
            status: u16::try_from(answer.get("status")?.as_u64()?).ok()?,
            body: STANDARD.decode(answer.get("body")?.as_str()?).ok()?,
            etag: answer
                .get("etag")
                .and_then(Value::as_str)
                .map(str::to_owned),
        })
    }
}

impl ByteSource for Runner<'_> {
    fn open(&self, url: &Url, start: u64) -> Result<Opened, SourceError> {
        let answer = self
            .0
            .borrow_mut()
            .ask(json!({"need":"fetch","url":url.as_str(),"start":start}))
            .map_err(|_| SourceError::Transient)?;
        match answer.get("refused").and_then(Value::as_bool) {
            Some(true) => return Err(SourceError::Refused),
            _ if answer.is_null() => return Err(SourceError::Transient),
            _ => {}
        }
        let bytes = STANDARD
            .decode(
                answer
                    .get("body")
                    .and_then(Value::as_str)
                    .ok_or(SourceError::Transient)?,
            )
            .map_err(|_| SourceError::Transient)?;
        let range = answer
            .get("content_range")
            .and_then(Value::as_array)
            .and_then(|r| {
                Some((
                    r.first()?.as_u64()?,
                    r.get(1)?.as_u64()?,
                    r.get(2)?.as_u64()?,
                ))
            });
        Ok(Opened {
            status: answer
                .get("status")
                .and_then(Value::as_u64)
                .and_then(|s| u16::try_from(s).ok())
                .ok_or(SourceError::Transient)?,
            content_range: range,
            content_length: Some(bytes.len() as u64),
            reader: Box::new(Cursor::new(bytes)),
        })
    }
}

struct NoSleep;

impl Sleeper for NoSleep {
    fn sleep(&self, _: Duration) {}
}

fn layout(root: &Path) -> Layout {
    Layout::new(KnownFolders {
        local_app_data: root.join("local"),
        start_menu_programs: root.join("start"),
        desktop: root.join("desktop"),
    })
}

fn found_json(found: &Found) -> Value {
    json!({"version":found.version,"file_name":found.file_name,"size":found.size,"sha256":found.sha256,
        "package_url":found.package_url.as_str(),"mandatory":found.mandatory,"satisfies_minimum":found.satisfies_minimum})
}

fn leave_effect(effect: &LeaveEffect) -> Value {
    match effect {
        LeaveEffect::ShowCover => json!({"kind":"show_cover"}),
        LeaveEffect::CloseView => json!({"kind":"close_view"}),
        LeaveEffect::Wipe(hosts) => json!({"kind":"wipe","hosts":hosts}),
        LeaveEffect::StartTimer(seconds) => json!({"kind":"start_timer","seconds":seconds}),
        LeaveEffect::CancelTimer => json!({"kind":"cancel_timer"}),
        LeaveEffect::Finished => json!({"kind":"finished"}),
    }
}

fn flow_effect(effect: &FlowEffect) -> Value {
    match effect {
        FlowEffect::PresentSheet(sheet) => {
            json!({"kind":"present_sheet","sheet":format!("{:?}", sheet.kind),
            "title":sheet.title,"buttons":sheet.buttons,"wait_seconds":sheet.wait_seconds,
            "choices":sheet.choices.iter().map(|c| format!("{c:?}")).collect::<Vec<_>>()})
        }
        FlowEffect::ShowNotice { text, persistent } => {
            json!({"kind":"notice","text":text,"persistent":persistent})
        }
        FlowEffect::ShowCover(text) => json!({"kind":"show_cover","text":text}),
        FlowEffect::CloseView => json!({"kind":"close_view"}),
        FlowEffect::Wipe(hosts) => json!({"kind":"wipe","hosts":hosts}),
        FlowEffect::LeaveCompleted(reason) => json!({"kind":"leave_completed","reason":reason}),
        FlowEffect::StartTimer(timer, seconds) => {
            json!({"kind":"start_timer","timer":format!("{timer:?}"),"seconds":seconds})
        }
        FlowEffect::CancelTimer(timer) => {
            json!({"kind":"cancel_timer","timer":format!("{timer:?}")})
        }
        FlowEffect::CheckHandIn => json!({"kind":"check_hand_in"}),
        other => {
            json!({"kind":format!("{other:?}").split(['(', '{', ' ']).next().unwrap_or("").to_lowercase()})
        }
    }
}

struct Driver {
    io: RefCell<Io>,
    native: Option<Native>,
    flow: Option<GenericExamFlow<FileLeaveMarkerStore>>,
    recovered: Option<fp_session::leave::GentleLeave<FileLeaveMarkerStore>>,
    found: Option<Found>,
}

impl Driver {
    fn native(&mut self) -> Result<&mut Native, Failure> {
        self.native
            .as_mut()
            .ok_or_else(|| "NotInitialised".to_owned())
    }

    fn flow(&mut self) -> Result<&mut GenericExamFlow<FileLeaveMarkerStore>, Failure> {
        self.flow.as_mut().ok_or_else(|| "NoFlow".to_owned())
    }

    fn effects(fx: Vec<FlowEffect>) -> Value {
        json!({"effects": fx.iter().map(flow_effect).collect::<Vec<_>>()})
    }

    fn execute(&mut self, command: Command) -> Result<Value, Failure> {
        match command {
            Command::NativeInit {
                device_id,
                app_key,
                signing_public,
                oj_public,
                now_ms,
            } => {
                let lock_id = new_lock_id().map_err(fail)?;
                let store = SharedState::default();
                let mut seed = store.clone();
                seed.save(NativeLockState::new(lock_id.clone(), now_ms).map_err(fail)?)
                    .map_err(fail)?;
                self.native = Some(Native {
                    device: device_id,
                    app_key,
                    signing_public: decode32(&signing_public)?,
                    oj_public: decode32(&oj_public)?,
                    session: NativeSession::new(Some(&lock_id)).map_err(fail)?,
                    lock_id: lock_id.clone(),
                    engine: NativeExitEngine::new(store.clone()),
                    store,
                    request: None,
                    plan: PollPlan::default(),
                });
                Ok(
                    json!({"lock_id":lock_id,"display":native_exit::display_lock_id(&lock_id).map_err(fail)?}),
                )
            }
            Command::NativeRegister => {
                let n = self.native()?;
                let request =
                    ServerSecretRequest::new(n.app_key.as_bytes(), &n.lock_id, &n.device, None)
                        .map_err(fail)?;
                Ok(
                    json!({"request":{"method":"POST","path":"/api/native-exit/locks",
                    "body":serde_json::to_value(&request).map_err(fail)?}}),
                )
            }
            Command::NativeRegistered { status, body, boot } => {
                let n = self.native()?;
                if status != 201 {
                    return Err(format!("Refused({status})"));
                }
                let reply = SignedVerifierReply::parse(&body.to_string()).map_err(fail)?;
                if !reply.verifies_signature(&n.signing_public, &n.lock_id, &n.device) {
                    return Err("UntrustedVerifier".into());
                }
                let mut store = n.store.clone();
                let mut state = store.load().map_err(fail)?.ok_or("NoLock")?;
                state.verifier = Some(reply.verifier.clone());
                state.verifier_signature = Some(STANDARD.encode(reply.signature));
                state.verifier_created = reply.created;
                state.device = Some(n.device.clone());
                state.boot = Some(boot);
                store.save(state).map_err(fail)?;
                Ok(json!({"registered":true,"created":reply.created}))
            }
            Command::NativeClaim { contest } => {
                let n = self.native()?;
                n.session.begin_claim(&contest).map_err(fail)?;
                let request = n.session.request().map_err(fail)?;
                let nonce = request.nonce().to_owned();
                n.request = Some(request);
                Ok(json!({"nonce":nonce,"device":n.device}))
            }
            Command::NativeAccept {
                envelope,
                now_s,
                joining,
            } => {
                let n = self.native()?;
                let request = n.request.clone().ok_or("NoRequest")?;
                let live = verify_live(
                    &envelope,
                    &n.oj_public,
                    &request,
                    &n.device,
                    n.session.binding(),
                    now_s,
                )
                .map_err(fail)?;
                let (state, lock, deadline) = {
                    let c = live.context();
                    (
                        format!("{:?}", c.state()),
                        c.lock_id().map(str::to_owned),
                        c.deadline(),
                    )
                };
                let had_binding = n.session.binding().is_some();
                let accepted = n.session.accept(live, now_s);
                n.request = None;
                let release = release_decide(&accepted, joining, had_binding);
                let action = accepted.map_err(fail)?;
                let mut store = n.store.clone();
                if let Some(mut saved) = store.load().map_err(fail)? {
                    saved.last_context = Some(envelope);
                    saved.binding = n.session.binding().cloned();
                    saved.contest = n.session.binding().map(|b| b.contest.clone());
                    store.save(saved).map_err(fail)?;
                }
                Ok(
                    json!({"action":format!("{action:?}"),"release":format!("{release:?}"),
                    "state":state,"lock":lock,"deadline":deadline}),
                )
            }
            Command::NativeAttempt {
                code,
                now_ms,
                mono_s,
                boot,
                now_s,
            } => {
                let n = self.native()?;
                let trust = VerifierTrust {
                    signing_key: &n.signing_public,
                    device_id: &n.device,
                    policy_key: Some(&n.oj_public),
                    fingerprint: Some(&n.device),
                    now_seconds: now_s,
                    session: Some(&n.session),
                };
                let result = n.engine.attempt(
                    &code,
                    now_ms,
                    &Monotonic {
                        boot,
                        seconds: mono_s,
                    },
                    |state| trust.trusts(state),
                );
                Ok(match result {
                    AttemptResult::Wrong { remaining } => {
                        json!({"result":"Wrong","remaining":remaining})
                    }
                    AttemptResult::Wait { until_ms } => {
                        json!({"result":"Wait","until_ms":until_ms})
                    }
                    other => json!({"result":format!("{other:?}")}),
                })
            }
            Command::NativePoll { now_s, renewed } => {
                let n = self.native()?;
                let now = Duration::try_from_secs_f64(now_s).map_err(fail)?;
                let kind = n.plan.next(now);
                if renewed && kind == PollKind::Renew {
                    n.plan.renew_succeeded(now);
                }
                Ok(json!({"kind":format!("{kind:?}")}))
            }
            Command::NativeState => {
                let n = self.native()?;
                let state = n.store.clone().load().map_err(fail)?.ok_or("NoLock")?;
                Ok(
                    json!({"wrong":state.wrong,"attempts":state.attempts,"until_ms":state.until_ms,
                    "bound":n.session.binding().is_some(),"verifier":state.verifier.is_some(),
                    "lock_id":state.lock_id}),
                )
            }
            Command::SiteState {
                status,
                body,
                signed_in,
            } => Ok(
                json!({"site":match student_site_state(status, body.as_ref(), signed_in) {
                    SiteState::Connected => "connected",
                    SiteState::Registered => "registered",
                    SiteState::Unregistered => "unregistered",
                }}),
            ),
            Command::SetupFor {
                body,
                from_first_screen,
            } => {
                let config =
                    GenericExamConfig::from_json(&body, from_first_screen).ok_or("NotGeneric")?;
                let setup = config.setup;
                Ok(
                    json!({"exam_type":format!("{:?}", setup.exam_type()),"site":format!("{:?}", setup.site()),
                    "self_started":setup.self_started(),"refuses_quit":setup.refuses_quit(),
                    "quit_action":format!("{:?}", setup.quit_action()),
                    "needs_teacher_way_out":setup.needs_teacher_way_out()}),
                )
            }
            Command::GenericOpen {
                body,
                from_first_screen,
                attempt_id,
                hosts,
                marker,
                auto_quit_seconds,
            } => {
                let config =
                    GenericExamConfig::from_json(&body, from_first_screen).ok_or("NotGeneric")?;
                let setup: Setup = config.setup;
                let mut flow = GenericExamFlow::new(
                    config,
                    &attempt_id,
                    &hosts,
                    FileLeaveMarkerStore::new(marker),
                );
                if let Some(seconds) = auto_quit_seconds {
                    flow.set_auto_quit_seconds(seconds);
                }
                self.flow = Some(flow);
                Ok(json!({"quit_action":format!("{:?}", setup.quit_action()),
                    "allows_leaving":matches!(setup.quit_action(), Action::LeaveAfterWait | Action::LeaveWithWarning)}))
            }
            Command::GenericQuit => Ok(Self::effects(self.flow()?.quit_pressed())),
            Command::GenericKeepWorking => Ok(Self::effects(self.flow()?.keep_working_pressed())),
            Command::GenericSheet { choice } => {
                let choice = match choice.as_str() {
                    "KeepWorking" => QuitChoice::KeepWorking,
                    "Leave" => QuitChoice::Leave,
                    "EnterExitCode" => QuitChoice::EnterExitCode,
                    _ => return Err("BadChoice".into()),
                };
                Ok(Self::effects(self.flow()?.sheet_answered(choice)))
            }
            Command::GenericFinishPage { url } => {
                let url = Url::parse(&url).map_err(fail)?;
                Ok(Self::effects(self.flow()?.finish_page_seen(&url)))
            }
            Command::GenericDeadline => Ok(Self::effects(self.flow()?.deadline_reached())),
            Command::GenericDeadlineMoved => Ok(Self::effects(self.flow()?.deadline_moved_later())),
            Command::GenericHandInChecked { confirmed } => {
                Ok(Self::effects(self.flow()?.hand_in_checked(confirmed)))
            }
            Command::GenericSignedHandIn => {
                Ok(Self::effects(self.flow()?.signed_hand_in_confirmed()))
            }
            Command::GenericTimer { timer } => {
                let timer = match timer.as_str() {
                    "AutoQuit" => FlowTimer::AutoQuit,
                    "TimeUp" => FlowTimer::TimeUp,
                    "Gentle" => FlowTimer::Gentle,
                    _ => return Err("BadTimer".into()),
                };
                Ok(Self::effects(self.flow()?.timer_elapsed(timer)))
            }
            Command::GenericWipeDone => Ok(Self::effects(self.flow()?.wipe_done())),
            Command::GenericAbort => Ok(Self::effects(self.flow()?.abort())),
            Command::GenericDispose => Ok(Self::effects(self.flow()?.dispose())),
            Command::GenericInspect => {
                let flow = self.flow()?;
                Ok(
                    json!({"leaving":flow.leaving(),"self_started":flow.self_started(),
                    "marker":flow.store().and_then(|s| s.load()).map(|m| m.attempt_id)}),
                )
            }
            Command::GenericRecover { marker } => {
                let Some((leave, effects)) =
                    recover_interrupted_leave(FileLeaveMarkerStore::new(marker))
                else {
                    return Ok(json!({"recovered":null}));
                };
                let attempt = leave.recovered_attempt().map(str::to_owned);
                self.recovered = Some(leave);
                Ok(
                    json!({"recovered":attempt,"effects":effects.iter().map(leave_effect).collect::<Vec<_>>()}),
                )
            }
            Command::GenericRecoveredTimer => {
                let leave = self.recovered.as_mut().ok_or("NoRecovery")?;
                Ok(
                    json!({"effects":leave.timer_elapsed().iter().map(leave_effect).collect::<Vec<_>>()}),
                )
            }
            Command::GenericRecoveredWipeDone => {
                let leave = self.recovered.as_mut().ok_or("NoRecovery")?;
                Ok(
                    json!({"effects":leave.wipe_done().iter().map(leave_effect).collect::<Vec<_>>(),
                    "marker_left":leave.store().load().is_some()}),
                )
            }
            Command::UpdateCheck {
                root,
                server,
                current,
                installed,
                locked,
                exam_bound,
            } => {
                let server = Url::parse(&server).map_err(fail)?;
                let layout = layout(&root);
                let runner = Runner(&self.io);
                let result = check_for_update(&CheckEnv {
                    layout: &layout,
                    server: &server,
                    current: &current,
                    context: UpdateContext {
                        installed,
                        locked,
                        exam_bound,
                        device_preview: false,
                    },
                    api: &runner,
                    files: &runner,
                    sleeper: &NoSleep,
                    keep_going: &|| true,
                })
                .map_err(|e| e.to_string())?;
                self.found = None;
                Ok(match result {
                    CheckResult::Update(found) => {
                        let value = found_json(&found);
                        self.found = Some(found);
                        json!({"result":"update","found":value})
                    }
                    CheckResult::UpToDate { answer } => {
                        json!({"result":"up_to_date","latest":answer.latest})
                    }
                    CheckResult::Manual { answer, .. } => {
                        json!({"result":"manual","setup_url":answer.setup_url.map(|u| u.to_string())})
                    }
                    CheckResult::FeedBehind { answer } => {
                        json!({"result":"feed_behind","latest":answer.latest})
                    }
                    CheckResult::Rejected { version, .. } => {
                        json!({"result":"rejected","version":version})
                    }
                    CheckResult::Refused(reason) => {
                        json!({"result":"refused","reason":reason.wire_reason()})
                    }
                    CheckResult::NoAnswer { cached } => {
                        json!({"result":"no_answer","cached":cached.is_some()})
                    }
                })
            }
            Command::UpdateStage { root, current } => {
                let found = self.found.clone().ok_or("NoUpdateFound")?;
                let layout = layout(&root);
                let runner = Runner(&self.io);
                let mut progress = |_: u64, _: u64| {};
                let staged = download_and_stage(
                    &layout,
                    &found,
                    &current,
                    &runner,
                    &PlainDirs,
                    &mut Options {
                        sleeper: &NoSleep,
                        keep_going: &|| true,
                        progress: &mut progress,
                    },
                )
                .map_err(|e| e.to_string())?;
                let files: BTreeMap<_, _> = staged
                    .manifest
                    .files
                    .iter()
                    .map(|f| (f.path.clone(), json!({"sha256":f.sha256,"size":f.size})))
                    .collect();
                Ok(json!({"staged":staged.version,"files":files,
                    "dir":layout.staged(&staged.version).to_string_lossy()}))
            }
            Command::TlsDecide {
                pins,
                leaf,
                chain,
                anchors,
                hostname_matches,
                platform_trusted,
            } => {
                let decode = |list: &[String]| -> Result<Vec<Vec<u8>>, Failure> {
                    list.iter()
                        .map(|d| STANDARD.decode(d).map_err(fail))
                        .collect()
                };
                let leaf = STANDARD.decode(leaf).map_err(fail)?;
                let chain = decode(&chain)?;
                let anchors = decode(&anchors)?;
                let chain_refs: Vec<&[u8]> = chain.iter().map(Vec::as_slice).collect();
                let anchor_refs: Vec<&[u8]> = anchors.iter().map(Vec::as_slice).collect();
                let pins = CertificatePins::parse(&pins).map_err(fail)?;
                let decision = pinned_tls_decision(
                    &pins,
                    &CertificateEvidence {
                        leaf_der: Some(&leaf),
                        hostname_matches,
                        platform_trusted,
                        platform_chain_der: &chain_refs,
                        rebuilt_chain: None,
                    },
                    &anchor_refs,
                );
                Ok(json!({"decision":match decision {
                    TlsDecision::AcceptPlatformPinnedChain => "accept".to_owned(),
                    TlsDecision::AcceptRebuiltPinnedChain => "accept_rebuilt".to_owned(),
                    TlsDecision::Reject(why) => format!("reject:{why:?}"),
                }}))
            }
        }
    }
}

fn run() -> Result<(), ()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut driver = Driver {
        io: RefCell::new(Io {
            reader: Box::new(io::BufReader::new(stdin)),
            writer: Box::new(io::BufWriter::new(stdout)),
        }),
        native: None,
        flow: None,
        recovered: None,
        found: None,
    };
    for _ in 0..MAX_COMMANDS {
        let mut line = Vec::new();
        let read = driver
            .io
            .borrow_mut()
            .reader
            .by_ref()
            .take(MAX_LINE + 1)
            .read_until(b'\n', &mut line)
            .map_err(|_| ())?;
        if read == 0 {
            return Ok(());
        }
        let reply = if read as u64 > MAX_LINE {
            json!({"error":"input-too-large"})
        } else {
            match serde_json::from_slice::<Command>(&line) {
                Ok(command) => match driver.execute(command) {
                    Ok(value) => value,
                    Err(error) => json!({"error":error}),
                },
                Err(_) => json!({"error":"invalid-input"}),
            }
        };
        let mut io = driver.io.borrow_mut();
        serde_json::to_writer(&mut io.writer, &reply).map_err(|_| ())?;
        writeln!(io.writer).map_err(|_| ())?;
        io.writer.flush().map_err(|_| ())?;
    }
    Err(())
}

fn main() -> ExitCode {
    if run().is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
