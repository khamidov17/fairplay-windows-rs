# Round 9: Box and homework sign-in panel controls

The read-only C# `BoxView.xaml` / `HomeworkLoginView.xaml` expose the current host and a persistent Close action. Their code-behind updates the host on WebView2 SourceChanged. The application already handled both close actions and private-profile cleanup, but the Rust shell retained the generic FairPlay title and an underlying exam SetToolbar command could hide the panel's Close control.

The shell now derives a host-only label on initial Navigate and subsequent SourceChanged. Credentials, path, query, fragment, and port never enter that label. Parsing is bounded to 16 KiB and displayed host length to 253 bytes; non-web or invalid addresses clear it. Box and Homework retain their own native toolbar controls while the application updates the underlying exam toolbar. Those underlying dynamic buttons are hidden and their command dispatch is disabled until the panel closes. Closing the panel restores the underlying buttons without changing exam authority.

Evidence:

- `panel_policy` contains two portable tests for ownership and host-only labels, including credentials and oversized input.
- The existing mandatory Windows WebView fixture now exercises actual native Box/Homework controls: apply an exam toolbar while each panel is open, verify Close remains visible/enabled, verify the rendered label omits credentials, hide the underlying action, then remove the panel and restore that action. These additions create no browser controller and navigate no network address.
- Existing application tests in `box_homework.rs` cover toolbar close, cancellation, lock-ending cleanup, and profile wiping.

Validation: native `fp-shell panel_policy` tests passed 2/2 (`out/round-9-panels-native.log`); App Box/Homework tests passed 33/33 (`out/round-9-panels-app.log`). The Windows all-target check compiled the new native-control fixture; complete Windows lint is being repeated by the coordinator team. Actual Windows control execution still requires the coordinator's next Windows CI run; cross-compilation alone is not desktop acceptance.
