#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reading {
    pub percent: u8,
    pub charging: bool,
}

impl Reading {
    pub fn from_power_status(ac: u8, flag: u8, percent: u8) -> Option<Self> {
        (flag != 255 && flag & 128 == 0 && percent <= 100).then_some(Self {
            percent,
            charging: ac == 1,
        })
    }

    pub fn script(self) -> Option<String> {
        if self.percent > 100 {
            return None;
        }
        let level = if self.percent == 100 {
            "1".to_owned()
        } else if self.percent == 0 {
            "0".to_owned()
        } else if self.percent.is_multiple_of(10) {
            format!("0.{}", self.percent / 10)
        } else {
            format!("0.{:02}", self.percent)
        };
        Some(format!(
            "window.fairplayBattery={{level:{level},charging:{}}};window.dispatchEvent(new Event('fairplay-battery'));",
            self.charging
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_source_script_and_unknown_power_values() {
        for (percent, level) in [
            (0, "0"),
            (1, "0.01"),
            (10, "0.1"),
            (45, "0.45"),
            (90, "0.9"),
            (100, "1"),
        ] {
            for (ac, charging) in [(0, false), (1, true), (255, false)] {
                assert_eq!(
                    Reading::from_power_status(ac, 0, percent)
                        .unwrap()
                        .script()
                        .unwrap(),
                    format!(
                        "window.fairplayBattery={{level:{level},charging:{charging}}};window.dispatchEvent(new Event('fairplay-battery'));"
                    )
                );
            }
        }
        for flag in [128, 129, 255] {
            assert!(Reading::from_power_status(1, flag, 80).is_none());
        }
        for percent in [101, 255] {
            assert!(Reading::from_power_status(1, 0, percent).is_none());
            assert!(
                Reading {
                    percent,
                    charging: true
                }
                .script()
                .is_none()
            );
        }
    }
}
