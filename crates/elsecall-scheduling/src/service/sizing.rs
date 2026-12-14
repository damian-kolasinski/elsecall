//! The size a request is admitted with: what it declared, raised by its label's
//! history where that shows it needs more, or learned when it declared none.
use super::{Scheduler, log};
use crate::{learning, record::SizeBasis};
use elsecall_contract::scheduling_model::{
    capacity::Cores,
    request::{Kind, WorkRequest},
    timestamp::Timestamp,
};

/// Where a request's size came from, and the declared size history raised.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Sizing {
    pub(super) basis: SizeBasis,
    pub(super) raised_from: Option<Cores>,
}

impl From<SizeBasis> for Sizing {
    fn from(basis: SizeBasis) -> Self {
        Sizing {
            basis,
            raised_from: None,
        }
    }
}

impl Scheduler {
    /// Applies the label's learned size and says where the size came from.
    ///
    /// Without a declared size, a learned size replaces the default. A declared
    /// size is raised to a larger learned one (`[estimates] raise_declared`) and
    /// never lowered: CPU time counts only the command's own processes, not the
    /// simulators and daemons it starts, so history can show a label needs more
    /// than it declares but not that it needs less. A learned size never exceeds
    /// this member's capacity, and a member a learned size is offered to shrinks
    /// it to its own, so learning alone cannot make a request too large.
    pub(super) fn learn_size(&self, request: &mut WorkRequest, now: Timestamp) -> Sizing {
        let raise = self.parameters.estimates.raise_declared;
        if request.size_declared && !raise {
            return SizeBasis::Declared.into();
        }
        let fallback = if request.size_declared {
            SizeBasis::Declared
        } else {
            SizeBasis::Default
        };
        let Some(label) = request
            .label
            .as_deref()
            .filter(|_| request.kind == Kind::Run)
        else {
            return fallback.into();
        };
        let trust = &self.parameters.estimates;
        let since = Timestamp::from_millis(
            now.millis()
                .saturating_sub(trust.recency.as_millis() as u64),
        );
        let records = match self
            .records
            .history(label, since, learning::records_read(trust))
        {
            Ok(records) => records,
            Err(error) => {
                log("run_history_unavailable", &error);
                return fallback.into();
            }
        };
        let Some(learned) = learning::size(&learning::samples(&records, now, trust.recency), trust)
        else {
            return fallback.into();
        };
        let size = learned
            .size
            .min(self.capacity.capacity)
            .max(Cores::from_millis(500));
        let basis = SizeBasis::Learned {
            samples: learned.samples,
        };
        if !request.size_declared {
            request.size = size;
            return basis.into();
        }
        if size <= request.size {
            return SizeBasis::Declared.into();
        }
        let declared = request.size;
        request.size = size;
        Sizing {
            basis,
            raised_from: Some(declared),
        }
    }
}
