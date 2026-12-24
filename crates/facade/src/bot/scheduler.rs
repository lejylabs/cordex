//! Lifecycle-bound periodic and background tasks for [`Bot`](super::Bot).

use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;

use super::{BoxFuture, Context, Handler, Shared};
use crate::Result;

/// Cancellation token passed to [`Bot::background`](super::Bot::background) tasks.
///
/// Triggered automatically when [`Bot::run_until_ctrl_c`](super::Bot::run_until_ctrl_c)
/// or [`Bot::run_until`](super::Bot::run_until) begins shutting down.
#[derive(Clone, Debug)]
pub struct ShutdownToken {
    rx: watch::Receiver<bool>,
}

impl ShutdownToken {
    /// Whether shutdown has been requested.
    pub fn is_cancelled(&self) -> bool {
        *self.rx.borrow()
    }

    /// Wait until shutdown is requested.
    pub async fn cancelled(&self) {
        let mut rx = self.rx.clone();
        if *rx.borrow() {
            return;
        }
        let _ = rx.wait_for(|&stopped| stopped).await;
    }
}

/// Controller for cancelling and joining spawned scheduler tasks.
pub struct SchedulerHandle {
    tx: watch::Sender<bool>,
    handles: Vec<JoinHandle<()>>,
}

impl SchedulerHandle {
    /// Signal all scheduled and background tasks to stop and wait for them
    /// (bounded by `timeout`).
    pub async fn shutdown(self, timeout: Duration) {
        let _ = self.tx.send(true);
        let join_all = async {
            for handle in self.handles {
                let _ = handle.await;
            }
        };
        let _ = tokio::time::timeout(timeout, join_all).await;
    }
}

pub(super) type BackgroundHandler = Arc<dyn Fn(Context, ShutdownToken) -> BoxFuture + Send + Sync>;

pub(super) enum ScheduledTask {
    Periodic {
        interval: Duration,
        immediate: bool,
        handler: Handler<Context>,
    },
    Daily {
        hour: u8,
        minute: u8,
        handler: Handler<Context>,
    },
    Background {
        handler: BackgroundHandler,
    },
}

const DAY: u64 = 86_400;

/// Seconds after midnight, if the time exists.
fn second_of_day(hour: u8, minute: u8) -> Option<u64> {
    (hour < 24 && minute < 60).then(|| u64::from(hour) * 3600 + u64::from(minute) * 60)
}

/// Next Unix time strictly after `after` that is `second` seconds into a UTC day.
fn next_daily(after: u64, second: u64) -> u64 {
    let today = after - after % DAY + second;
    if today > after { today } else { today + DAY }
}

fn unix_now() -> Duration {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
}

/// Checked when the bot starts, like the command definitions.
pub(super) fn validate(tasks: &[ScheduledTask]) -> Result<()> {
    for task in tasks {
        if let ScheduledTask::Daily { hour, minute, .. } = task
            && second_of_day(*hour, *minute).is_none()
        {
            return Err(crate::Error::other(format!(
                "daily_at({hour}, {minute}): not a time of day (0-23, 0-59)"
            )));
        }
    }
    Ok(())
}

/// Spawn all registered scheduled/background tasks and return a [`SchedulerHandle`].
pub(super) fn spawn_all(shared: &Arc<Shared>, tasks: &[ScheduledTask]) -> SchedulerHandle {
    let (tx, rx) = watch::channel(false);
    let token = ShutdownToken { rx };
    let mut join_handles = Vec::with_capacity(tasks.len());

    for task in tasks {
        let ctx = Context {
            shared: Arc::clone(shared),
            shard: cordex_gateway::ShardId::one(),
        };
        let token = token.clone();
        match task {
            ScheduledTask::Periodic {
                interval,
                immediate,
                handler,
            } => {
                let interval = *interval;
                let immediate = *immediate;
                let handler = Arc::clone(handler);
                join_handles.push(tokio::spawn(async move {
                    run_periodic(ctx, token, interval, immediate, handler).await;
                }));
            }
            ScheduledTask::Daily {
                hour,
                minute,
                handler,
            } => {
                let Some(second) = second_of_day(*hour, *minute) else {
                    tracing::error!(hour, minute, "daily_at: not a time of day; task skipped");
                    continue;
                };
                let handler = Arc::clone(handler);
                join_handles.push(tokio::spawn(run_daily(ctx, token, second, handler)));
            }
            ScheduledTask::Background { handler } => {
                let handler = Arc::clone(handler);
                join_handles.push(tokio::spawn(async move {
                    run_guarded("background", ctx.clone(), handler(ctx, token)).await;
                }));
            }
        }
    }

    SchedulerHandle {
        tx,
        handles: join_handles,
    }
}

async fn run_periodic(
    ctx: Context,
    token: ShutdownToken,
    interval: Duration,
    immediate: bool,
    handler: Handler<Context>,
) {
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    if !immediate {
        // Consume the immediate first tick so the first run happens after `interval`.
        ticker.tick().await;
    }

    loop {
        tokio::select! {
            () = token.cancelled() => break,
            _ = ticker.tick() => {
                run_guarded("scheduler", ctx.clone(), handler(ctx.clone())).await;
            }
        }
    }
}

/// Sleep until `now` (Unix time) reaches `target`. Timers ignore clock changes
/// and may stop while the machine is suspended, so look again every hour.
async fn sleep_until_unix(target: u64, now: impl Fn() -> Duration) {
    loop {
        let rest = Duration::from_secs(target).saturating_sub(now());
        if rest.is_zero() {
            return;
        }
        tokio::time::sleep(rest.min(Duration::from_secs(3600))).await;
    }
}

async fn run_daily(ctx: Context, token: ShutdownToken, second: u64, handler: Handler<Context>) {
    let mut target = next_daily(unix_now().as_secs(), second);
    loop {
        tokio::select! {
            () = token.cancelled() => return,
            () = sleep_until_unix(target, unix_now) => {}
        }
        run_guarded("scheduler", ctx.clone(), handler(ctx.clone())).await;
        if token.is_cancelled() {
            return;
        }
        // Counting from `target` avoids a second run on the same day; a run
        // that took longer than a day skips the missed ones.
        target = next_daily(target.max(unix_now().as_secs()), second);
    }
}

async fn run_guarded(
    kind: &'static str,
    ctx: Context,
    fut: Pin<Box<dyn Future<Output = Result<()>> + Send>>,
) {
    let result = CatchUnwind(AssertUnwindSafe(fut)).await;
    match result {
        Ok(Ok(())) => {}
        Ok(Err(err)) => {
            tracing::error!(kind, %err, "scheduled task returned an error");
            if let Some(on_error) = &ctx.shared.handlers.on_error {
                on_error(ctx.clone(), err).await;
            }
        }
        Err(payload) => {
            let msg = payload
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                .unwrap_or("unknown panic");
            tracing::error!(kind, panic = msg, "scheduled task panicked");
        }
    }
}

struct CatchUnwind<F>(AssertUnwindSafe<F>);

impl<F: Future + Unpin> Future for CatchUnwind<F> {
    type Output = std::thread::Result<F::Output>;

    fn poll(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        std::panic::catch_unwind(AssertUnwindSafe(|| Pin::new(&mut self.0.0).poll(cx)))
            .map_or_else(|err| std::task::Poll::Ready(Err(err)), |poll| poll.map(Ok))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_daily_is_later_today_or_tomorrow() {
        let eight = second_of_day(8, 0).unwrap();
        let midnight = 20_000 * DAY;
        assert_eq!(next_daily(midnight, eight), midnight + eight);
        assert_eq!(next_daily(midnight + eight - 1, eight), midnight + eight);
        assert_eq!(next_daily(midnight + eight, eight), midnight + DAY + eight);
        assert_eq!(next_daily(midnight, 0), midnight + DAY);
        assert_eq!(second_of_day(24, 0), None);
        assert_eq!(second_of_day(8, 60), None);
    }

    #[tokio::test(start_paused = true)]
    async fn waiting_follows_the_wall_clock() {
        let start = tokio::time::Instant::now();
        sleep_until_unix(DAY, || start.elapsed()).await;
        assert_eq!(start.elapsed().as_secs(), DAY);

        // The clock jumps five hours ahead after the first hour.
        let start = tokio::time::Instant::now();
        let clock = || {
            let elapsed = start.elapsed();
            if elapsed < Duration::from_secs(3600) {
                elapsed
            } else {
                elapsed + Duration::from_hours(5)
            }
        };
        sleep_until_unix(8 * 3600, clock).await;
        assert_eq!(start.elapsed().as_secs(), 3 * 3600);
    }
}
