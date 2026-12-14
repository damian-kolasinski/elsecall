//! Keep the latest observation per local calendar day for one week.
use elsecall_contract::scheduling_model::timestamp::Timestamp;
use elsecall_contract::storage::{Category, Estimate};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct Size {
    pub bytes: u64,
    pub partial: bool,
}
pub(super) type Sizes = BTreeMap<Category, Size>;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Sample {
    pub day: i64,
    pub at: Timestamp,
    pub sizes: Sizes,
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub(super) struct History(Vec<Sample>);

impl History {
    pub(super) fn record(&mut self, sample: Sample) {
        self.0
            .retain(|s| s.day < sample.day && s.day >= sample.day - 7);
        self.0.push(sample);
    }
    pub(super) fn latest(&self) -> Option<Timestamp> {
        self.0.last().map(|s| s.at)
    }
    pub(super) fn estimates(&self) -> Vec<Estimate> {
        let Some(last) = self.0.last() else {
            return vec![];
        };
        let mut result = Vec::new();
        for (&category, size) in &last.sizes {
            let bytes = |sample: &Sample| {
                sample
                    .sizes
                    .get(&category)
                    .filter(|s| !s.partial)
                    .map(|s| s.bytes)
            };
            let mut days_growing = 0;
            let mut days_compared = 0;
            for pair in self.0.windows(2) {
                if pair[0].day + 1 == pair[1].day
                    && let (Some(a), Some(b)) = (bytes(&pair[0]), bytes(&pair[1]))
                {
                    days_compared += 1;
                    days_growing += u8::from(b > a);
                }
            }
            let delta_7d_bytes = self
                .0
                .first()
                .filter(|s| s.day == last.day - 7)
                .and_then(|s| i64::try_from(i128::from(bytes(last)?) - i128::from(bytes(s)?)).ok());
            result.push(Estimate {
                category,
                bytes: size.bytes,
                partial: size.partial,
                days_growing,
                days_compared,
                delta_7d_bytes,
            });
        }
        result.sort_by_key(|e| std::cmp::Reverse(e.bytes));
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compares_calendar_days_once_and_excludes_gaps_and_partial_readings() {
        let mut h = History::default();
        for (day, bytes, partial) in [
            (0, 1, false),
            (1, 30, false),
            (1, 20, false),
            (2, 40, false),
            (3, 50, true),
            (6, 60, false),
            (8, 5, false),
        ] {
            h.record(Sample {
                day,
                at: Timestamp::now(),
                sizes: BTreeMap::from([(Category::Developer, Size { bytes, partial })]),
            });
        }
        let e = &h.estimates()[0];
        assert_eq!(
            (e.days_growing, e.days_compared, e.delta_7d_bytes),
            (1, 1, Some(-15))
        );
        assert_eq!(h.0.len(), 5);
    }
}
