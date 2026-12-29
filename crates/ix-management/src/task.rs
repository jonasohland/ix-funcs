use std::time::{Duration, Instant};

use tokio::{
    task::{JoinError, JoinHandle},
    time::{Interval, MissedTickBehavior},
};

pub fn interval(period: Duration) -> Interval {
    let mut interval = tokio::time::interval(period);
    interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
    interval
}

pub async fn reached(time: Option<Instant>) {
    match time {
        Some(time) => tokio::time::sleep_until(time.into()).await,
        None => std::future::pending().await,
    }
}

pub async fn finished<T>(job: Option<&mut JoinHandle<T>>) -> T {
    match job {
        Some(job) => result(job.await),
        None => std::future::pending().await,
    }
}

/// Runs a function that blocks on another thread.
pub async fn unblock<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    result(tokio::task::spawn_blocking(work).await)
}

/// Runs work of a manager that blocks on another thread.
pub async fn blocking<M: Send + 'static>(mut manager: M, work: impl FnOnce(&mut M) + Send + 'static) -> M {
    unblock(move || {
        work(&mut manager);
        manager
    })
    .await
}

pub fn result<T>(result: Result<T, JoinError>) -> T {
    result.unwrap_or_else(|error| std::panic::resume_unwind(error.into_panic()))
}
