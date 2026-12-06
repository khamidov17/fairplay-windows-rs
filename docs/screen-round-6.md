# Round 6 physical screen measurement

`fp_core::screen` ports the physical-pixel calculations in C# `ScreenGeometry`; `fp_windows::screen` supplies read-only observations corresponding to `ScreenRects`. It does not place windows or infer a real monitor arrangement from test rectangles. W27 remains partial until placement, resize/DPI/display-change handling and actual multi-monitor acceptance are integrated.

## Portable geometry

Validated `Rect` values retain signed physical origins and nonnegative dimensions. Endpoints and unions must fit signed 32-bit Win32 coordinates. Private fields prevent construction of wrapped rectangles, while comparisons/gaps use wider arithmetic. An overflowing union, negative dimensions, excessive monitor list or nonfinite conversion cannot become a successful coverage decision.

DPI 48–960 maps to `dpi / 96`; other integer DPI inputs retain the source fallback of scale 1. Conversion rounds half away from zero. Explicit floating scale inputs must be finite and positive; unlike source fallback/casts for nonsensical values, invalid values fail rather than produce wrapped or silently changed geometry.

Initial normal size converts the preferred DIP dimensions, shrinks to the actual work area and centers there. Fit-inside preserves an already fitting size/position, shrinks oversized windows and clamps the position. Minimum dimensions are limited by the floored work-area DIP dimensions. Empty work-area behavior for fit-inside remains the source's unchanged rectangle; creating an initial window without a usable work area fails explicitly.

The cover target unions all usable sources: the virtual-screen metric, every enumerated monitor and the window's own nearest monitor. Negative origins and stale virtual-screen metrics are preserved. No usable source is an error, not a simulated screen or all-clear result. Coverage permits at most one pixel of gap and two pixels of overhang per edge. Content fill permits one pixel of gap; the baseline's allowance for an oversized view extending beyond the client is preserved. A view's content-fill predicate must be combined with the outer window's cover predicate.

## Native API and boundaries

`screen::measure(None)` returns actual virtual/monitor geometry. `screen::measure(Some(hwnd_as_usize))` additionally captures the owning window's actual outer/client rectangles, nearest monitor/work area and DPI. Window observation requires a live HWND belonging to the current process and current thread, checked before and after the queries. Its own creation awareness, queried with `GetWindowDpiAwarenessContext`, must also be PerMonitorV2: temporarily changing the caller thread cannot establish that an unaware-created window uses the expected client coordinate space. Placement/effect code should call it from its owner UI thread and separately validate its own window lifetime token.

Every measurement temporarily enters PerMonitorV2 thread DPI awareness, verifies that context, and restores and verifies the previous context before returning success. An RAII fallback also restores on error/unwind. The scope is thread-bound. No process-wide awareness setting is changed. Failure to establish or restore the context is an error; the adapter never labels an unverified coordinate space physical.

Monitor enumeration is bounded to 64 entries and contains callback panics. Every entry comes from actual `GetMonitorInfoW`; invalid, empty or non-contained work areas fail. Window/client measurements use `GetWindowRect`, `GetClientRect` and `ClientToScreen`; `GetDpiForWindow` must return a plausible actual value. The API does not silently substitute 96 DPI for a failed window query. It requires the modern DPI APIs already expected by the Windows application baseline.

Display topology and window layout can change between individual Win32 calls. This is a bounded observation, not an atomic display-topology snapshot. The union prevents stale individual metrics from shrinking the observed target; the real owner controller must remeasure after display/DPI/layout changes and verify the final placement. WebView2 content bounds, crop/occlusion and visual multi-monitor verification remain separate acceptance work. Full placement-log formatting is not added by this slice; compact rectangle formatting is available.

## Validation

Seven portable tests pass, including the C# 150%/200% startup-size examples, 125% negative-origin monitor, normal fitting/minimums, all source monitor-union cases, each one/two-pixel gap edge, two/three-pixel overhang, taskbar/status-row strips, content fill and overflow/nonfinite adversarial cases.

Three Windows tests cross-compile with all-target clippy and warnings denied. They read actual monitor data, verify thread-DPI restoration on success and failure, measure an owned window on a private non-input desktop, and reject malformed geometry/enumeration overflow. They never switch the input desktop or move an existing user window. No native Windows runtime result or physical mixed-DPI acceptance is claimed from this Mac.
