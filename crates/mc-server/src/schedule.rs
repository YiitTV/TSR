//! Stop between iterations so shutdown cannot detach a blocking tick or save.
use std::{future::Future, time::Duration};
use tokio::{
    sync::watch,
    task::JoinHandle,
    time::{Instant, MissedTickBehavior, interval_at},
};

pub(crate) fn periodic<F, Fut>(
    mut shutdown: watch::Receiver<bool>,
    period: Duration,
    immediate: bool,
    mut work: F,
) -> JoinHandle<()>
where
    F: FnMut() -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    tokio::spawn(async move {
        let first = if immediate {
            Instant::now()
        } else {
            Instant::now() + period
        };
        let mut timer = interval_at(first, period);
        timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                _ = shutdown.wait_for(|stop| *stop) => break,
                _ = timer.tick() => {},
            }
            work().await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::oneshot;

    #[tokio::test]
    async fn shutdown_waits_for_active_iteration_and_rejects_another() {
        let (stop, rx) = watch::channel(false);
        let (started, ready) = oneshot::channel();
        let (release, resume) = oneshot::channel();
        let mut signals = Some((started, resume));
        let handle = periodic(rx, Duration::from_millis(1), true, move || {
            let (started, resume) = signals.take().expect("unexpected second iteration");
            async move {
                started.send(()).unwrap();
                resume.await.unwrap();
            }
        });
        ready.await.unwrap();
        stop.send(true).unwrap();
        tokio::task::yield_now().await;
        assert!(!handle.is_finished());
        release.send(()).unwrap();
        handle.await.unwrap();
    }

    #[tokio::test]
    async fn shutdown_interrupts_wait_for_first_save() {
        let (stop, rx) = watch::channel(false);
        let handle = periodic(rx, Duration::from_secs(60), false, || async {
            panic!("unexpected autosave");
        });
        stop.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(2), handle)
            .await
            .unwrap()
            .unwrap();
    }
}
