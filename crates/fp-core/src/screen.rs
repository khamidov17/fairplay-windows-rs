#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeometryError {
    Invalid,
    Overflow,
    Empty,
    Limit,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    left: i32,
    top: i32,
    width: i32,
    height: i32,
}

impl Rect {
    pub fn new(left: i32, top: i32, width: i32, height: i32) -> Result<Self, GeometryError> {
        if width < 0 || height < 0 {
            return Err(GeometryError::Invalid);
        }
        left.checked_add(width).ok_or(GeometryError::Overflow)?;
        top.checked_add(height).ok_or(GeometryError::Overflow)?;
        Ok(Self {
            left,
            top,
            width,
            height,
        })
    }
    pub fn from_ltrb(left: i32, top: i32, right: i32, bottom: i32) -> Result<Self, GeometryError> {
        Self::new(
            left,
            top,
            right.checked_sub(left).ok_or(GeometryError::Overflow)?,
            bottom.checked_sub(top).ok_or(GeometryError::Overflow)?,
        )
    }
    pub fn left(self) -> i32 {
        self.left
    }
    pub fn top(self) -> i32 {
        self.top
    }
    pub fn width(self) -> i32 {
        self.width
    }
    pub fn height(self) -> i32 {
        self.height
    }
    pub fn right(self) -> i32 {
        self.left + self.width
    }
    pub fn bottom(self) -> i32 {
        self.top + self.height
    }
    pub fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }
    pub fn contains(self, other: Self) -> bool {
        other.left >= self.left
            && other.top >= self.top
            && other.right() <= self.right()
            && other.bottom() <= self.bottom()
    }
    pub fn union(self, other: Self) -> Result<Self, GeometryError> {
        Self::from_ltrb(
            self.left.min(other.left),
            self.top.min(other.top),
            self.right().max(other.right()),
            self.bottom().max(other.bottom()),
        )
    }
    pub fn short(self) -> String {
        format!("{},{} {}x{}", self.left, self.top, self.width, self.height)
    }
}

pub fn scale(dpi: u32) -> f64 {
    if (48..=960).contains(&dpi) {
        f64::from(dpi) / 96.0
    } else {
        1.0
    }
}
fn valid_scale(scale: f64) -> Result<(), GeometryError> {
    if !scale.is_finite() || scale <= 0.0 {
        Err(GeometryError::Invalid)
    } else {
        Ok(())
    }
}
pub fn to_px(dip: f64, scale: f64) -> Result<i32, GeometryError> {
    valid_scale(scale)?;
    if !dip.is_finite() {
        return Err(GeometryError::Invalid);
    }
    let value = (dip * scale).round();
    if !value.is_finite() || value < f64::from(i32::MIN) || value > f64::from(i32::MAX) {
        return Err(GeometryError::Overflow);
    }
    Ok(value as i32)
}
pub fn to_dip(px: i32, scale: f64) -> Result<f64, GeometryError> {
    valid_scale(scale)?;
    let value = f64::from(px) / scale;
    if value.is_finite() {
        Ok(value)
    } else {
        Err(GeometryError::Overflow)
    }
}
pub fn initial_normal(
    width_dip: f64,
    height_dip: f64,
    scale: f64,
    work: Rect,
) -> Result<Rect, GeometryError> {
    if work.is_empty() {
        return Err(GeometryError::Empty);
    }
    let width = to_px(width_dip, scale)?.min(work.width);
    let height = to_px(height_dip, scale)?.min(work.height);
    if width <= 0 || height <= 0 {
        return Err(GeometryError::Invalid);
    }
    Rect::new(
        work.left + (work.width - width) / 2,
        work.top + (work.height - height) / 2,
        width,
        height,
    )
}
pub fn fit_inside(rect: Rect, work: Rect) -> Result<Rect, GeometryError> {
    if work.is_empty() {
        return Ok(rect);
    }
    let width = rect.width.clamp(1, work.width);
    let height = rect.height.clamp(1, work.height);
    Rect::new(
        rect.left.clamp(work.left, work.right() - width),
        rect.top.clamp(work.top, work.bottom() - height),
        width,
        height,
    )
}
pub fn min_size_for(
    work: Rect,
    scale: f64,
    min_width: f64,
    min_height: f64,
) -> Result<(f64, f64), GeometryError> {
    if work.is_empty()
        || !min_width.is_finite()
        || !min_height.is_finite()
        || min_width <= 0.0
        || min_height <= 0.0
    {
        return Err(GeometryError::Invalid);
    }
    Ok((
        min_width.min(to_dip(work.width, scale)?.floor()),
        min_height.min(to_dip(work.height, scale)?.floor()),
    ))
}
pub fn bounding_box(rects: &[Rect]) -> Result<Option<Rect>, GeometryError> {
    if rects.len() > 1024 {
        return Err(GeometryError::Limit);
    }
    let mut result: Option<Rect> = None;
    for rect in rects.iter().copied().filter(|rect| !rect.is_empty()) {
        result = Some(match result {
            Some(prior) => prior.union(rect)?,
            None => rect,
        });
    }
    Ok(result)
}
pub fn cover_target(
    virtual_screen: Option<Rect>,
    monitors: &[Rect],
    window_monitor: Option<Rect>,
) -> Result<Rect, GeometryError> {
    let mut result = bounding_box(monitors)?;
    for rect in [virtual_screen, window_monitor]
        .into_iter()
        .flatten()
        .filter(|rect| !rect.is_empty())
    {
        result = Some(match result {
            Some(prior) => prior.union(rect)?,
            None => rect,
        });
    }
    result.ok_or(GeometryError::Empty)
}
pub fn gaps(window: Rect, target: Rect) -> [u64; 4] {
    [
        (i64::from(window.left) - i64::from(target.left)).max(0) as u64,
        (i64::from(window.top) - i64::from(target.top)).max(0) as u64,
        (i64::from(target.right()) - i64::from(window.right())).max(0) as u64,
        (i64::from(target.bottom()) - i64::from(window.bottom())).max(0) as u64,
    ]
}
pub fn covers(window: Rect, target: Rect) -> bool {
    covers_with(window, target, 2, 1)
}
pub fn covers_with(window: Rect, target: Rect, tolerance: u32, gap_tolerance: u32) -> bool {
    if window.is_empty()
        || target.is_empty()
        || gaps(window, target)
            .iter()
            .any(|gap| *gap > u64::from(gap_tolerance))
    {
        return false;
    }
    [
        i64::from(target.left) - i64::from(window.left),
        i64::from(target.top) - i64::from(window.top),
        i64::from(window.right()) - i64::from(target.right()),
        i64::from(window.bottom()) - i64::from(target.bottom()),
    ]
    .into_iter()
    .all(|overhang| overhang <= i64::from(tolerance))
}
pub fn fills(client: Rect, view: Rect) -> bool {
    !client.is_empty() && !view.is_empty() && gaps(view, client).into_iter().all(|gap| gap <= 1)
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

/// The log line of one placement decision. The key fields come first and every rectangle is
/// compact, so the line stays well under [`MAX_LOG_LINE`] characters.
#[allow(clippy::too_many_arguments)]
pub fn placement_line(
    why: &str,
    covers: bool,
    target: Rect,
    before: Rect,
    final_rect: Rect,
    virtual_screen: Rect,
    monitor: Option<Rect>,
    work: Option<Rect>,
    dpi: u32,
    awareness: i32,
    extra: Option<&str>,
) -> String {
    let short = |r: Option<Rect>| r.map_or_else(|| "?".to_owned(), Rect::short);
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
pub fn format_scale(value: f64) -> String {
    let text = format!("{:.2}", (value * 100.0).round() / 100.0);
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}
