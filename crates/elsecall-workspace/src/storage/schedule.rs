use elsecall_contract::scheduling_model::timestamp::Timestamp;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Schedule {
    pub hour: u8,
    pub every_hours: u8,
}
impl Default for Schedule {
    fn default() -> Self {
        Self {
            hour: 3,
            every_hours: 24,
        }
    }
}
impl Schedule {
    pub(super) fn valid(self) -> bool {
        self.hour < 24 && matches!(self.every_hours, 1 | 2 | 3 | 4 | 6 | 8 | 12 | 24)
    }
    /// Local-hour slots avoid running twice during the autumn clock change.
    pub(super) fn slot(self, hour: i64) -> i64 {
        let anchor = i64::from(self.hour);
        hour - (hour - anchor).rem_euclid(i64::from(self.every_hours))
    }
}

pub(super) fn local_hour(at: Timestamp) -> i64 {
    let seconds = (at.millis() / 1000) as libc::time_t;
    let mut local = std::mem::MaybeUninit::uninit();
    // SAFETY: localtime_r writes the supplied tm on success and retains no references.
    let offset = unsafe {
        if libc::localtime_r(&seconds, local.as_mut_ptr()).is_null() {
            0
        } else {
            local.assume_init().tm_gmtoff
        }
    };
    (seconds + offset).div_euclid(3600)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nightly_and_subdaily_boundaries() {
        let daily = Schedule::default();
        assert_eq!([2, 3, 26, 27].map(|h| daily.slot(h)), [-21, 3, 3, 27]);
        let often = Schedule {
            hour: 23,
            every_hours: 6,
        };
        assert_eq!([22, 23, 24, 29].map(|h| often.slot(h)), [17, 23, 23, 29]);
        assert!(
            !Schedule {
                hour: 24,
                every_hours: 0
            }
            .valid()
        );
    }
}
