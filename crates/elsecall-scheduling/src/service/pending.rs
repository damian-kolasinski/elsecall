use super::{Grant, Outcome, Result, RunId, Scheduler, Weak, oneshot};

/// A request waiting for its decision. If the caller goes away first, as when its
/// connection closes and the handler is dropped, the request is withdrawn, or a
/// grant that was sent but never delivered is ended.
pub(super) struct Pending {
    pub(super) scheduler: Weak<Scheduler>,
    pub(super) id: RunId,
    pub(super) receiver: Option<oneshot::Receiver<Result<Grant>>>,
}
impl Drop for Pending {
    fn drop(&mut self) {
        let (Some(mut receiver), Some(scheduler)) =
            (self.receiver.take(), self.scheduler.upgrade())
        else {
            return;
        };
        let mut book = scheduler.book();
        match receiver.try_recv() {
            Ok(Ok(grant)) => scheduler.end(
                &mut book,
                &grant.run_id,
                Outcome::Cancelled {
                    reason: "The caller disconnected before the grant arrived.".into(),
                },
            ),
            Err(oneshot::error::TryRecvError::Empty) => {
                scheduler.cancel(
                    &mut book,
                    &self.id,
                    "The caller disconnected while waiting.",
                );
            }
            Err(oneshot::error::TryRecvError::Closed) if book.entries.contains_key(&self.id) => {
                scheduler.end(
                    &mut book,
                    &self.id,
                    Outcome::Cancelled {
                        reason: "The caller disconnected before dispatch.".into(),
                    },
                );
            }
            Ok(Err(_)) | Err(oneshot::error::TryRecvError::Closed) => (),
        }
    }
}
