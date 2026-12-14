//! What the fleet reports of this member's copies: the adapter of
//! `fleet::CopiesReport` over housekeeping.
use elsecall_contract::failure::Result;
use elsecall_fleet::fleet::{CopiesDisk, CopiesReport, CopiesUsage};
use elsecall_workspace::housekeeping::pass::Housekeeper;
use std::sync::Arc;

pub(crate) struct FleetCopies(
    pub Arc<Housekeeper>,
    pub Arc<elsecall_workspace::storage::Storage>,
);

impl CopiesReport for FleetCopies {
    fn usage(&self) -> Result<CopiesUsage> {
        let summary = self.0.summary()?;
        Ok(CopiesUsage {
            storage: Some(self.1.report()),
            copies: summary.copies,
            copies_bytes: summary.copies_bytes,
            unmeasured_copies: summary.unmeasured_copies,
            stores: summary.stores,
            stores_bytes: summary.stores_bytes,
            disk: summary.disk.map(|disk| CopiesDisk {
                total_bytes: Some(disk.total_bytes),
                available_bytes: disk.available_bytes,
                threshold_bytes: disk.threshold_bytes,
                pressure: disk.pressure,
            }),
            last_pass_at: summary.last_pass_at,
        })
    }
}
