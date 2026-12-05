# Native deadline and process consent policy, round 3

These are portable policy components, not desktop effects. Whole-feature parity for deadline release, process enforcement and Connect remains unchecked.

## Deadline authority

`fp_core::deadline::DeadlineFailsafe` consumes only a `NativeSession`'s accepted context. Its constructor binds to that session's private random owner. Signature verification alone, a public deserialized `Context`, a stored binding or another session cannot populate it. `NativeSession::accept` first verifies current request ownership, nonce, time, device/exam binding and expected lock. The failsafe reads the resulting context through a crate-private observation method; the public session API remains unchanged.

Every accepted request generation is processed at most once. Repeated UI ticks cannot re-arm the same context, postpone the hard limit indefinitely or count the same response as a new answer to a probe. `next` re-observes the session before returning any decision, so a newly accepted extension or hold is applied even if a caller omitted a separate `observe` call. A restored session has no accepted live context and therefore cannot arm from writable saved deadline fields. The failsafe has no serialization implementation.

The Windows baseline timing is preserved: the conservative signed issue reference is `expires - 60` seconds, then the student's signed deadline plus 20 minutes is mapped onto a sleep-inclusive monotonic clock. A newer deadline replaces it even when earlier. When due, `next` records and returns one probe at most per minute. Only a newer accepted response without a deadline extension, or the two-hour hard bound after due, produces `Release`. Network failures and unverifiable replies never enter the observation path. Probes and effects are still the host's responsibility.

A hold, terminal state or active context with no deadline disarms. A finishing context without a deadline preserves the last armed deadline/probe state, unless held. This hold-first ordering matches Mac and deliberately corrects the inspected C# early return that otherwise retained a held finishing deadline. Mac's other timing choices (`expires` without the conservative 60-second adjustment and a 30-second fire-time tolerance) are not substituted for the stricter Windows calculation.

The injected clock is unsigned milliseconds; all signed deadline arithmetic uses `i128`, avoiding overflow or unsigned underflow even for a full `u64` uptime. Backward time disarms and consumes the current observation. The same accepted context cannot restore authority after that error; a fresh accepted context and clock recovery are required. Production callers must use `fp_windows::runtime::interrupt_millis`, never wall time or mixed epochs. A new runtime/session/failsafe is required after process restart. The object must never be transferred across boot contexts.

`Step::Release` is a policy result, not a native unlock capability. The future host must serialize work, avoid overlapping renew/probe requests, check its matching OS lock owner/generation immediately before effects, close protected browser surfaces, coordinate watchdog/restoration ordering and retry failed release effects. No OS release is implemented here.

## Process consent

`fp_core::process_consent` ports the new C# `Connect/PoliteLock.cs` decisions. Existing DKU mode preserves keep/close/immediate-deny actions and the ability to force after the separately implemented grace. Polite Connect mode never produces a kill or permits force. Only processes listed in the student's affirmative answer can be asked to close or have windows hidden. Consent binds PID plus creation ticks, so PID reuse and newly opened apps are not included. Missing creation time or PID zero cannot be consented. Cancel/keep-open, policy change and release forget consent; assigning the same policy retains it. A new affirmative answer replaces rather than appends to the previous list.

The API owns its agreed set and exposes copied process identities, so callers cannot mutate that set through a returned collection. Rust's exclusive mutation model leaves synchronization to the host rather than holding an internal mutex across UI or native calls. No process names, deny list, process enumeration, friendly listing UI, events or close/hide/kill effects are supplied by this component. The eventual guard must recheck the current policy and held creation identity immediately before each effect; a previously computed `ProcessMove` is not an authorization token.

## Tests and review

Thirteen deadline tests pass using independently signed Ed25519 envelopes and the real verification/session pipeline. They cover the exact grace calculation; minute probes and two-hour limit; verified equal/shorter deadline release; extra time; hold/terminal/no-deadline; finishing; duplicate observation; cross-session refusal; clock reversal; unaccepted/wrong-lock replies; full-width uptime; and restored binding without live authority.

Five process-consent tests cover the original DKU decision matrix, no answer/keep-open, explicit consent and PID reuse, unknown identity, all polite actions never forcing, and consent replacement/reset. These are policy tests only.

The configuration and Windows-runtime agents independently reviewed the deadline code against `../fairplay-windows/src/FairPlay.Core/ExamDeadlineFailsafe.cs`, relevant `NativeLockTests.cs` cases, and `../fairplay/mac/Sources/Proctora/DeadlineFailsafe.swift`. No definite defect remained in the reviewed slice. The Windows-runtime agent independently compared process consent with the latest C# `PoliteLock` and tests. Final workspace validation is recorded in `validation-round-3.md`.
