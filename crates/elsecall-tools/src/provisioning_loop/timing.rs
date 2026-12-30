//! How long the loop waits, and how often it looks.
use std::time::Duration;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Timing {
    pub(crate) poll: Duration,
    /// How long a change must stay put before it is planned.
    pub(crate) quiet: Duration,
    /// The longest a change waits for that, and the longest a member waits
    /// after a plan or apply that failed, or a plan that missed something.
    pub(crate) longest: Duration,
    /// A member not planned for this long is planned anyway.
    pub(crate) periodic: Duration,
}

impl Timing {
    pub(crate) const PRODUCTION: Self = Self {
        poll: Duration::from_secs(60),
        quiet: Duration::from_secs(60),
        longest: Duration::from_secs(10 * 60),
        periodic: Duration::from_secs(6 * 60 * 60),
    };
}
