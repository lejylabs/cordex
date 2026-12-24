//! Page through replies with buttons.

use std::future::{Future, ready};
use std::time::Duration;

use cordex_interactions::Reply;
use cordex_interactions::handle::ResponseState;
use cordex_model::component::{ActionRow, Button};
use cordex_model::message::AllowedMentions;

use super::context::{ComponentContext, with_row};
use super::{CommandContext, error_text};
use crate::{Error, Result};

const PREFIX: &str = "cordex_page:";
/// Acknowledge a click when loading its page takes longer (Discord waits 3 s).
const ACKNOWLEDGE_AFTER: Duration = Duration::from_secs(2);

/// Pages with buttons below them; [`CommandContext::paginate`] with options.
///
/// ```no_run
/// use std::time::Duration;
/// use cordex::prelude::*;
///
/// async fn leaderboard(ctx: CommandContext) -> cordex::Result<()> {
///     // Builds a page only when somebody opens it.
///     Paginator::new(Duration::from_secs(60))
///         .jump_buttons(true)
///         .run_lazy(&ctx, 200, |page| async move {
///             // let rows = db.top(page * 10, 10).await.or_other()?;
///             Ok(Reply::new(format!("Places {} and below", page * 10 + 1)))
///         })
///         .await
/// }
/// ```
#[derive(Debug, Clone)]
#[must_use = "call `run` or `run_lazy`"]
pub struct Paginator {
    timeout: Duration,
    start: usize,
    jump: bool,
    labels: [Box<str>; 4],
    other_user: Box<str>,
}

impl Paginator {
    /// Disable the buttons `timeout` after the last click.
    pub fn new(timeout: Duration) -> Self {
        Self {
            timeout,
            start: 0,
            jump: false,
            labels: ["⏮".into(), "◀".into(), "▶".into(), "⏭".into()],
            other_user: "Only the command author can change pages.".into(),
        }
    }

    /// Open this page first (from 0; too large values open the last one).
    pub fn start_at(mut self, page: usize) -> Self {
        self.start = page;
        self
    }

    /// Also show buttons to the first and last page.
    pub fn jump_buttons(mut self, enabled: bool) -> Self {
        self.jump = enabled;
        self
    }

    /// Labels of the buttons to the first, previous, next and last page.
    pub fn labels(mut self, labels: [&str; 4]) -> Self {
        self.labels = labels.map(Into::into);
        self
    }

    /// Ephemeral answer when somebody else clicks.
    pub fn other_user_message(mut self, message: impl Into<Box<str>>) -> Self {
        self.other_user = message.into();
        self
    }

    /// Show `pages` and return when the buttons have timed out. Without pages
    /// nothing is sent; a single page has no buttons.
    pub async fn run(
        &self,
        ctx: &CommandContext,
        pages: impl IntoIterator<Item = Reply>,
    ) -> Result<()> {
        let pages: Vec<Reply> = pages.into_iter().collect();
        self.run_lazy(ctx, pages.len(), |index| ready(Ok(pages[index].clone())))
            .await
    }

    /// Like [`run`](Self::run), but builds each of the `total` pages (from 0)
    /// only when it is opened.
    ///
    /// If building a page fails, the buttons are disabled and the error is
    /// returned; pass it on with `?` so that the user is told.
    pub async fn run_lazy<F, Fut>(&self, ctx: &CommandContext, total: usize, page: F) -> Result<()>
    where
        F: Fn(usize) -> Fut,
        Fut: Future<Output = Result<Reply>>,
    {
        let Some(last) = total.checked_sub(1) else {
            return Ok(());
        };
        let mut index = self.start.min(last);
        let mut current = page(index).await?;
        if last == 0 {
            if ctx.handle.state().await == ResponseState::Pending {
                return ctx.reply(current).await;
            }
            return ctx.show(current).await.map(|_| ());
        }
        let author = ctx.user().map(|u| u.id);
        let message = ctx
            .show(self.render(current.clone(), index, last, false))
            .await?;
        let mut clicks = ctx.clicks_with_prefix(message.id, PREFIX, None, Some(self.timeout));
        // The newest click has the longest-living token for the final edit.
        let mut newest: Option<ComponentContext> = None;
        let mut outcome = Ok(());
        while let Some(click) = clicks.next().await {
            if author.is_some() && click.user().map(|u| u.id) != author {
                let _ = click.reply_ephemeral(&*self.other_user).await;
                continue;
            }
            let target = match click.custom_id().strip_prefix(PREFIX) {
                Some("first") => 0,
                Some("prev") => index.saturating_sub(1),
                Some("next") => (index + 1).min(last),
                Some("last") => last,
                _ => continue,
            };
            let loaded = {
                let mut loading = std::pin::pin!(page(target));
                let quick = tokio::time::timeout(ACKNOWLEDGE_AFTER, &mut loading).await;
                if let Ok(loaded) = quick {
                    loaded
                } else {
                    let _ = click.defer_update().await;
                    loading.await
                }
            };
            match loaded {
                Ok(reply) => {
                    index = target;
                    current = reply;
                    let _ = click
                        .update(self.render(current.clone(), index, last, false))
                        .await;
                    newest = Some(click);
                }
                Err(error) => {
                    let _ = click.defer_update().await;
                    // `Error::User` and the error hook reach the user once
                    // the handler has returned the error.
                    if !matches!(error, Error::User { .. })
                        && ctx.shared.handlers.on_interaction_error.is_none()
                        && let Some(text) = error_text(ctx, &error, click.locale())
                    {
                        let reply = Reply::new(text).allowed_mentions(AllowedMentions::none());
                        let _ = click.followup(reply.ephemeral()).await;
                    }
                    newest = Some(click);
                    outcome = Err(error);
                    break;
                }
            }
        }
        let closed = self.render(current, index, last, true);
        let _ = match newest {
            Some(click) => click.edit(closed).await,
            None => ctx.edit(closed).await,
        };
        outcome
    }

    fn render(&self, page: Reply, index: usize, last: usize, closed: bool) -> Reply {
        let button = |id: &str, label: &str, usable: bool| {
            let button = Button::secondary(format!("{PREFIX}{id}"), label);
            if usable && !closed {
                button
            } else {
                button.disabled()
            }
        };
        let [first, prev, next, end] = &self.labels;
        let mut row = Vec::with_capacity(5);
        if self.jump {
            row.push(button("first", first, index > 0));
        }
        row.push(button("prev", prev, index > 0));
        row.push(button(
            "indicator",
            &format!("{} / {}", index + 1, last + 1),
            false,
        ));
        row.push(button("next", next, index < last));
        if self.jump {
            row.push(button("last", end, index < last));
        }
        with_row(page, ActionRow::new(row))
    }
}
