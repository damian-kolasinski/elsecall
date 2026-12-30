//! Asking several things at once.
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};

/// `ask`'s answer about every item, in the items' order, asking `at_once` at a time.
pub(crate) fn each<T: Sync, R: Send>(
    at_once: usize,
    items: &[T],
    ask: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let answers: Mutex<Vec<(usize, R)>> = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..at_once.min(items.len()) {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(i) else { break };
                    let answer = ask(item);
                    answers
                        .lock()
                        .expect("no panic while held")
                        .push((i, answer));
                }
            });
        }
    });
    let mut answers = answers.into_inner().expect("no panic while held");
    answers.sort_by_key(|(i, _)| *i);
    answers.into_iter().map(|(_, answer)| answer).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_about_everything_once_and_keeps_the_order() {
        let items: Vec<usize> = (0..50).collect();
        let doubled: Vec<usize> = (0..50).map(|i| i * 2).collect();
        assert_eq!(each(4, &items, |i| i * 2), doubled);
        assert!(each(4, &[] as &[usize], |i| *i).is_empty());
    }
}
