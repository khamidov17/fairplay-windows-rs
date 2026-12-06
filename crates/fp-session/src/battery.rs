//! Battery state for the page (BatteryScript.cs). Always an invariant-culture decimal point.

/// `percent` is 0..=100; anything else (255 = unknown) yields nothing.
pub fn script(percent: i32, on_ac: bool) -> Option<String> {
    if !(0..=100).contains(&percent) {
        return None;
    }
    // "0.##": at most two decimals, trailing zeros trimmed. percent/100 has exactly two.
    let level = if percent == 100 {
        "1".to_owned()
    } else if percent == 0 {
        "0".to_owned()
    } else {
        let s = format!("0.{percent:02}");
        s.trim_end_matches('0').to_owned()
    };
    let charging = if on_ac { "true" } else { "false" };
    Some(format!(
        "window.fairplayBattery={{level:{level},charging:{charging}}};window.dispatchEvent(new Event('fairplay-battery'));"
    ))
}

/// From `GetSystemPowerStatus`: 255 or the "no system battery" bit (128) means no battery.
pub fn for_power_status(
    ac_line_status: u8,
    battery_flag: u8,
    battery_life_percent: u8,
) -> Option<String> {
    if battery_flag == 255 || battery_flag & 128 != 0 {
        return None;
    }
    script(i32::from(battery_life_percent), ac_line_status == 1)
}
