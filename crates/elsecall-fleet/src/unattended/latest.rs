//! The settings as the service last read them, and how often it reads them.
use super::{Unattended, UnattendedReport};
use elsecall_contract::failure::Result;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

/// How often the settings are read again: a reading starts a few short programs,
/// and settings seldom change.
const EVERY: Duration = Duration::from_secs(5 * 60);
/// The same while one of them needs changing, so its attention item clears soon
/// after someone did.
const EVERY_WITH_GAPS: Duration = Duration::from_secs(30);

/// Reads this member's settings; blocking.
pub type Read = Arc<dyn Fn() -> Result<Unattended> + Send + Sync>;

/// The settings as last read. A reading that fails leaves the one before it.
#[derive(Default)]
pub struct Latest(Mutex<Option<Unattended>>);

impl Latest {
    /// Reads them now and every few minutes with `read`, until the returned task
    /// is aborted.
    pub fn follow(read: Read) -> (Arc<Self>, tokio::task::AbortHandle) {
        let latest = Arc::new(Self::default());
        let kept = latest.clone();
        let task = tokio::spawn(async move {
            loop {
                let read = read.clone();
                if let Ok(Ok(settings)) = tokio::task::spawn_blocking(move || read()).await {
                    *kept.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(settings);
                }
                let gaps = kept.unattended().is_some_and(|s| !s.gaps().is_empty());
                tokio::time::sleep(if gaps { EVERY_WITH_GAPS } else { EVERY }).await;
            }
        });
        (latest, task.abort_handle())
    }
}

impl UnattendedReport for Latest {
    fn unattended(&self) -> Option<Unattended> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use elsecall_contract::failure::Failure;
    use tokio::sync::mpsc;

    #[tokio::test(start_paused = true)]
    async fn a_failed_reading_leaves_the_one_before_it() {
        let sleeps = |minutes| Unattended {
            sleeps_after_minutes: Some(minutes),
            ..Default::default()
        };
        let readings = Mutex::new(vec![
            Ok(sleeps(0)),
            Err(Failure::new("unreadable", "No answer.", "Try again.")),
            Ok(sleeps(1)),
        ]);
        let (done, mut read) = mpsc::unbounded_channel();
        let (latest, reading) = Latest::follow(Arc::new(move || {
            let next = readings.lock().unwrap().pop();
            let _ = done.send(());
            next.unwrap_or_else(|| Ok(Unattended::default()))
        }));
        assert_eq!(latest.unattended(), None);
        let start = tokio::time::Instant::now();
        for expected in [1, 1, 0] {
            read.recv().await.unwrap();
            // Within the pause that follows each reading.
            tokio::time::sleep(Duration::from_secs(1)).await;
            assert_eq!(latest.unattended(), Some(sleeps(expected)));
        }
        // An open gap is looked at again soon, also after a reading that failed.
        assert!(start.elapsed() < EVERY);
        reading.abort();
    }
}
