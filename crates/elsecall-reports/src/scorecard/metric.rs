//! One measured quantity of a scorecard: its value, which way is better and
//! how to say it.
use serde::{Deserialize, Serialize};

/// Which way a metric should move for scheduling to have improved; context
/// metrics describe the period and take no verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Better {
    Lower,
    Higher,
    Context,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    /// A fraction from 0 to 1, shown as a percentage.
    Share,
    PerThousand,
    PerHundred,
    /// A multiple of a calm run's time.
    Ratio,
    Seconds,
    SecondsPerHour,
    Count,
    CoreHours,
    Bytes,
}

impl Unit {
    /// The smallest absolute change that counts as a change at all, so a few
    /// events in a quiet period never read as a trend.
    pub fn floor(self) -> f64 {
        match self {
            Unit::Share => 0.005,
            Unit::PerThousand => 1.0,
            Unit::PerHundred => 0.5,
            Unit::Ratio => 0.05,
            Unit::Seconds => 1.0,
            Unit::SecondsPerHour => 1.0,
            Unit::Count => 1.0,
            Unit::CoreHours => 1.0,
            Unit::Bytes => 64.0 * 1024.0 * 1024.0,
        }
    }
    pub fn show(self, value: f64) -> String {
        match self {
            Unit::Share => format!("{:.1}%", value * 100.0),
            Unit::PerThousand => format!("{value:.1} per 1000"),
            Unit::PerHundred => format!("{value:.1} per 100"),
            Unit::Ratio => format!("{value:.2}×"),
            Unit::Seconds => format!("{value:.1} s"),
            Unit::SecondsPerHour => format!("{value:.0} s per busy hour"),
            Unit::Count => format!("{value:.0}"),
            Unit::CoreHours => format!("{value:.0} core-hours"),
            Unit::Bytes => format!("{:.2} GB", value / 1e9),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Metric {
    pub title: String,
    pub better: Better,
    pub unit: Unit,
    /// Absent when the window holds nothing to measure it on.
    pub value: Option<f64>,
    /// The counts behind the value.
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub detail: serde_json::Map<String, serde_json::Value>,
}

impl Metric {
    pub(crate) fn new(title: &str, better: Better, unit: Unit, value: Option<f64>) -> Self {
        Self {
            title: title.into(),
            better,
            unit,
            value: value.filter(|v| v.is_finite()),
            detail: serde_json::Map::new(),
        }
    }
    pub(crate) fn with(mut self, key: &str, value: impl Into<serde_json::Value>) -> Self {
        self.detail.insert(key.into(), value.into());
        self
    }
}

/// `part` of `whole`, or nothing when there is no whole to measure against.
pub(crate) fn share(part: u64, whole: u64) -> Option<f64> {
    (whole > 0).then(|| part as f64 / whole as f64)
}

/// `part` per `per` of `whole`.
pub(crate) fn rate(part: f64, whole: f64, per: f64) -> Option<f64> {
    (whole > 0.0).then(|| part / whole * per)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_show_in_their_units_and_non_finite_values_are_absent() {
        assert_eq!(Unit::Share.show(0.0789), "7.9%");
        assert_eq!(Unit::Ratio.show(1.256), "1.26×");
        assert_eq!(Unit::Seconds.show(18.44), "18.4 s");
        assert_eq!(
            Metric::new("x", Better::Lower, Unit::Ratio, Some(f64::NAN)).value,
            None
        );
        assert_eq!(share(1, 0), None);
        assert_eq!(share(1, 4), Some(0.25));
        assert_eq!(rate(3.0, 1000.0, 1000.0), Some(3.0));
        assert_eq!(rate(3.0, 0.0, 1000.0), None);
    }
}
