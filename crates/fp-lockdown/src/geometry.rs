//! Physical-pixel window geometry for the exam window (C# `ScreenGeometry` + `PxRect`).
//!
//! Everything here works in physical pixels only: the shell measures with Win32 and places with
//! `SetWindowPos`, never through device-independent units.

/// A rectangle in PHYSICAL screen pixels (what `GetMonitorInfo` / `SetWindowPos` use).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PxRect {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

impl PxRect {
    pub const fn new(left: i32, top: i32, width: i32, height: i32) -> Self {
        Self {
            left,
            top,
            width,
            height,
        }
    }

    pub const fn from_ltrb(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self::new(
            left,
            top,
            right.saturating_sub(left),
            bottom.saturating_sub(top),
        )
    }

    pub const fn right(self) -> i32 {
        self.left.saturating_add(self.width)
    }

    pub const fn bottom(self) -> i32 {
        self.top.saturating_add(self.height)
    }

    pub const fn is_empty(self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    /// `left,top WxH`: compact, for the log.
    pub fn short(self) -> String {
        format!("{},{} {}x{}", self.left, self.top, self.width, self.height)
    }

    pub fn contains(self, other: Self) -> bool {
        other.left >= self.left
            && other.top >= self.top
            && other.right() <= self.right()
            && other.bottom() <= self.bottom()
    }

    /// The smallest rectangle holding both.
    pub fn union(self, other: Self) -> Self {
        Self::from_ltrb(
            self.left.min(other.left),
            self.top.min(other.top),
            self.right().max(other.right()),
            self.bottom().max(other.bottom()),
        )
    }
}

/// Maximum length of one log line (C# `EventLog.MaxLine`).
pub const MAX_LOG_LINE: usize = 400;

/// One line, at most [`MAX_LOG_LINE`] characters (C# `EventLog.Clean`). The key fields go first in
/// every message: only the tail is ever cut.
pub fn clean_log_line(text: &str) -> String {
    let flat: String = text
        .chars()
        .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
        .collect();
    if flat.chars().count() > MAX_LOG_LINE {
        let mut cut: String = flat.chars().take(MAX_LOG_LINE).collect();
        cut.push('\u{2026}');
        cut
    } else {
        flat
    }
}

/// Scale factor for a Win32 DPI value (96 = 100 %). 0 or nonsense falls back to 1.
pub fn scale(dpi: u32) -> f64 {
    if (48..=960).contains(&dpi) {
        f64::from(dpi) / 96.0
    } else {
        1.0
    }
}

fn round_away(value: f64) -> i32 {
    value
        .round()
        .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

pub fn to_px(dip: f64, scale: f64) -> i32 {
    round_away(dip * scale)
}

pub fn to_dip(px: i32, scale: f64) -> f64 {
    f64::from(px) / if scale > 0.0 { scale } else { 1.0 }
}

/// The unlocked window: the preferred size (device-independent units) at this scale, never larger
/// than the work area (taskbar excluded), centred in it.
pub fn initial_normal(
    pref_width_dip: f64,
    pref_height_dip: f64,
    scale: f64,
    work: PxRect,
) -> PxRect {
    let w = to_px(pref_width_dip, scale).min(work.width);
    let h = to_px(pref_height_dip, scale).min(work.height);
    PxRect::new(
        work.left + (work.width - w) / 2,
        work.top + (work.height - h) / 2,
        w,
        h,
    )
}

/// Keep a normal window fully inside the work area: shrink it to fit, then move it in. A window
/// that already fits is returned unchanged.
pub fn fit_inside(r: PxRect, work: PxRect) -> PxRect {
    if work.is_empty() {
        return r;
    }
    let w = r.width.clamp(1, work.width);
    let h = r.height.clamp(1, work.height);
    let x = r.left.clamp(work.left, work.right() - w);
    let y = r.top.clamp(work.top, work.bottom() - h);
    PxRect::new(x, y, w, h)
}

/// Minimum window size (device-independent units) that still fits the work area.
pub fn min_size_for(work: PxRect, scale: f64, min_width: f64, min_height: f64) -> (f64, f64) {
    (
        min_width.min(to_dip(work.width, scale).floor()),
        min_height.min(to_dip(work.height, scale).floor()),
    )
}

/// What a lock or a device-test preview must cover: the whole virtual screen, and never less than
/// the monitor the window is on. No usable virtual screen falls back to that monitor.
pub fn cover_target_with_monitor(virtual_screen: PxRect, window_monitor: Option<PxRect>) -> PxRect {
    let Some(monitor) = window_monitor.filter(|m| !m.is_empty()) else {
        return virtual_screen;
    };
    if virtual_screen.is_empty() {
        return monitor;
    }
    if virtual_screen.contains(monitor) {
        virtual_screen
    } else {
        virtual_screen.union(monitor)
    }
}

/// The bounding box of several monitors (empty rectangles ignored); empty when none.
pub fn bounding_box(rects: &[PxRect]) -> PxRect {
    rects
        .iter()
        .copied()
        .filter(|r| !r.is_empty())
        .reduce(PxRect::union)
        .unwrap_or_default()
}

/// The cover target from every source of truth: the virtual-screen metric, EVERY monitor Windows
/// enumerates (negative origins, mixed scaling) and the window's own monitor. The metric can lag
/// behind a plug or unplug; the enumeration cannot hide a monitor.
pub fn cover_target(
    virtual_screen: PxRect,
    monitors: &[PxRect],
    window_monitor: Option<PxRect>,
) -> PxRect {
    let all = bounding_box(monitors);
    let target = if all.is_empty() {
        virtual_screen
    } else if virtual_screen.is_empty() {
        all
    } else {
        virtual_screen.union(all)
    };
    cover_target_with_monitor(target, window_monitor)
}

/// The visible gap on each edge, in px (0 = none): left, top, right, bottom.
pub fn gaps(window: PxRect, target: PxRect) -> (i32, i32, i32, i32) {
    (
        (window.left - target.left).max(0),
        (window.top - target.top).max(0),
        (target.right() - window.right()).max(0),
        (target.bottom() - window.bottom()).max(0),
    )
}

/// True when the window covers the whole target: a gap of at most `gap_tolerance` px per edge
/// (1 px = fractional-DPI rounding) and an overhang of at most `tolerance` px.
pub fn covers(window: PxRect, target: PxRect, tolerance: i32, gap_tolerance: i32) -> bool {
    if target.is_empty() || window.is_empty() {
        return false;
    }
    let (left, top, right, bottom) = gaps(window, target);
    if left > gap_tolerance
        || top > gap_tolerance
        || right > gap_tolerance
        || bottom > gap_tolerance
    {
        return false;
    }
    target.left - window.left <= tolerance
        && target.top - window.top <= tolerance
        && window.right() - target.right() <= tolerance
        && window.bottom() - target.bottom() <= tolerance
}

/// [`covers`] with the defaults the lock uses (tolerance 2, gap tolerance 1).
pub fn covers_default(window: PxRect, target: PxRect) -> bool {
    covers(window, target, 2, 1)
}

/// True when the page view fills the window's client area edge to edge (only `slack` px of
/// rounding per edge is allowed).
pub fn fills(client: PxRect, view: PxRect, slack: i32) -> bool {
    !client.is_empty()
        && !view.is_empty()
        && view.left - client.left <= slack
        && view.top - client.top <= slack
        && client.right() - view.right() <= slack
        && client.bottom() - view.bottom() <= slack
}

/// The log line of one placement decision. The key fields come first and every rectangle is
/// compact, so the line stays well under [`MAX_LOG_LINE`] characters.
#[allow(clippy::too_many_arguments)]
pub fn placement_line(
    why: &str,
    covers: bool,
    target: PxRect,
    before: PxRect,
    final_rect: PxRect,
    virtual_screen: PxRect,
    monitor: Option<PxRect>,
    work: Option<PxRect>,
    dpi: u32,
    awareness: i32,
    extra: Option<&str>,
) -> String {
    let short = |r: Option<PxRect>| r.map_or_else(|| "?".to_owned(), PxRect::short);
    let mut line = format!(
        "placement covers={} why={} target={} final={} before={} virtual={} monitor={} work={} dpi={} scale={} awareness={}",
        if covers { "True" } else { "False" },
        why,
        target.short(),
        final_rect.short(),
        before.short(),
        virtual_screen.short(),
        short(monitor),
        short(work),
        dpi,
        format_scale(scale(dpi)),
        awareness
    );
    if let Some(extra) = extra {
        line.push(' ');
        line.push_str(extra);
    }
    line
}

/// C# `{scale:0.##}`.
fn format_scale(value: f64) -> String {
    let text = format!("{:.2}", (value * 100.0).round() / 100.0);
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(l: i32, t: i32, w: i32, h: i32) -> PxRect {
        PxRect::new(l, t, w, h)
    }

    #[test]
    fn scale_values() {
        assert_eq!(scale(96), 1.0);
        assert_eq!(scale(144), 1.5);
        assert_eq!(scale(0), 1.0);
        assert_eq!(scale(5000), 1.0);
    }

    #[test]
    fn initial_normal_fits_and_centres() {
        let work150 = r(0, 0, 1920, 1032);
        let r150 = initial_normal(1280.0, 820.0, 1.5, work150);
        assert!(work150.contains(r150) && r150.top >= 0);
        assert_eq!(r150, r(0, 0, 1920, 1032));
        assert_eq!(
            initial_normal(1280.0, 820.0, 2.0, r(0, 0, 3000, 1952)),
            r(220, 156, 2560, 1640)
        );
        let left = r(-2560, 0, 2560, 1400);
        let rl = initial_normal(1280.0, 820.0, 1.25, left);
        assert!(left.contains(rl) && rl.width == 1600 && rl.height == 1025);
    }

    #[test]
    fn fit_inside_moves_and_keeps() {
        let work150 = r(0, 0, 1920, 1032);
        assert_eq!(
            fit_inside(r(0, -99, 1920, 1230), work150),
            r(0, 0, 1920, 1032)
        );
        assert_eq!(
            fit_inside(r(1500, 100, 1000, 600), work150),
            r(920, 100, 1000, 600)
        );
        let already = r(100, 100, 800, 600);
        assert_eq!(fit_inside(already, work150), already);
    }

    #[test]
    fn min_size_follows_work_area() {
        assert_eq!(
            min_size_for(r(0, 0, 1920, 1032), 2.0, 900.0, 600.0),
            (900.0, 516.0)
        );
        assert_eq!(
            min_size_for(r(0, 0, 3000, 1952), 2.0, 900.0, 600.0),
            (900.0, 600.0)
        );
    }

    #[test]
    fn covers_basics() {
        assert!(covers(r(0, 0, 1920, 1080), r(0, 0, 1920, 1080), 0, 1));
        assert!(!covers_default(r(0, 0, 1280, 720), r(0, 0, 1920, 1080)));
    }

    #[test]
    fn cover_target_union_rules() {
        let virt = r(0, 0, 1920, 1080);
        assert_eq!(
            cover_target_with_monitor(virt, Some(r(0, 0, 1920, 1080))),
            virt
        );
        assert_eq!(
            cover_target_with_monitor(r(0, 0, 1280, 720), Some(r(0, 0, 1920, 1080))),
            r(0, 0, 1920, 1080)
        );
        assert_eq!(
            cover_target_with_monitor(r(0, 0, 0, 0), Some(r(0, 0, 2880, 1800))),
            r(0, 0, 2880, 1800)
        );
        assert_eq!(cover_target_with_monitor(virt, None), virt);
    }

    #[test]
    fn multi_monitor_unions() {
        let left = r(-1920, 0, 1920, 1080);
        let main = r(0, 0, 2880, 1800);
        let above = r(0, -1080, 1920, 1080);
        let vs = r(-1920, 0, 4800, 1800);
        assert_eq!(bounding_box(&[left, main]), vs);
        assert_eq!(bounding_box(&[main, above]), r(0, -1080, 2880, 2880));
        assert_eq!(
            bounding_box(&[left, main, above]),
            r(-1920, -1080, 4800, 2880)
        );
        assert!(bounding_box(&[PxRect::default(), main]) == main && bounding_box(&[]).is_empty());
        assert_eq!(cover_target(main, &[left, main], Some(main)), vs);
        assert_eq!(cover_target(main, &[main], Some(main)), main);
        assert_eq!(cover_target(PxRect::default(), &[left, main], None), vs);
        assert_eq!(cover_target(vs, &[], Some(main)), vs);
    }

    #[test]
    fn covers_tolerances_on_negative_origin() {
        let vs = r(-1920, 0, 4800, 1800);
        let main = r(0, 0, 2880, 1800);
        let ok = |w: PxRect| covers_default(w, vs);
        assert!(covers(vs, vs, 0, 1));
        assert!(!covers_default(main, vs));
        assert!(ok(r(-1920, 0, 4799, 1800)));
        assert!(!ok(r(-1920, 0, 4798, 1800)));
        assert!(ok(r(-1920, 0, 4800, 1799)));
        assert!(!ok(r(-1920, 0, 4800, 1798)));
        assert!(ok(r(-1919, 0, 4799, 1800)));
        assert!(!ok(r(-1918, 0, 4798, 1800)));
        assert!(ok(r(-1920, 1, 4800, 1799)));
        assert!(!ok(r(-1920, 2, 4800, 1798)));
        assert!(ok(r(-1919, 1, 4798, 1798)));
        assert!(!ok(r(-1918, 2, 4796, 1796)));
        assert!(ok(r(-1921, -1, 4802, 1802)));
        assert!(!ok(r(-1923, 0, 4803, 1800)));
        assert!(!covers_default(r(0, 0, 2880, 1752), main));
        assert!(!covers_default(PxRect::default(), vs) && !covers_default(vs, PxRect::default()));
    }

    #[test]
    fn gaps_report_each_edge() {
        let vs = r(-1920, 0, 4800, 1800);
        assert_eq!(gaps(r(-1918, 5, 4790, 1790), vs), (2, 5, 8, 5));
        assert_eq!(gaps(r(-1930, -2, 4900, 1900), vs), (0, 0, 0, 0));
    }

    #[test]
    fn fills_client_area() {
        let client = r(0, 0, 1920, 1080);
        assert!(fills(client, client, 1));
        assert!(fills(client, r(0, 0, 1919, 1079), 1));
        assert!(!fills(client, r(0, 0, 1920, 1056), 1));
        assert!(!fills(r(0, 0, 2880, 1800), r(0, 0, 2880, 1764), 1));
        assert!(!fills(client, r(0, 0, 1918, 1080), 1));
        assert!(!fills(client, PxRect::default(), 1));
    }

    #[test]
    fn placement_line_fits_and_keeps_key_fields_first() {
        let huge = r(-12345, -12345, 123456, 123456);
        let line = placement_line(
            "preview start, after layout",
            false,
            huge,
            huge,
            huge,
            huge,
            Some(huge),
            Some(huge),
            192,
            2,
            Some("content(px)=123456x123456 min=900x600"),
        );
        assert!(line.chars().count() < MAX_LOG_LINE);
        let cut = clean_log_line(&format!("{line}{}", "x".repeat(500)));
        assert!(cut.starts_with(
            "placement covers=False why=preview start, after layout target=-12345,-12345 123456x123456 final="
        ));
        assert!(cut.contains(" dpi=192 ") && cut.contains("awareness=2"));
        assert!(line.contains("scale=2 "));
    }

    #[test]
    fn log_line_flattens_and_cuts() {
        assert!(!clean_log_line("a\r\nb").contains('\n'));
        assert_eq!(
            clean_log_line(&"y".repeat(900)).chars().count(),
            MAX_LOG_LINE + 1
        );
        assert_eq!(format_scale(1.25), "1.25");
        assert_eq!(format_scale(1.5), "1.5");
        assert_eq!(format_scale(1.0), "1");
    }
}
