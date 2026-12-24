//! Audit log.

use std::collections::VecDeque;

use cordex_model::audit_log::{AuditLog, AuditLogEntry, AuditLogEvent};
use cordex_model::id::Id;
use cordex_model::id::marker::{AuditLogEntryMarker, GuildMarker, UserMarker};

use crate::client::Client;
use crate::error::HttpError;
use crate::route::Route;

query_request! {
    /// `GET /guilds/{guild_id}/audit-logs`, filters optional.
    GetAuditLog -> AuditLog {
        /// Only entries made by this user.
        user_id: Id<UserMarker>,
        /// Entries before this entry ID.
        before: Id<AuditLogEntryMarker>,
        /// Entries after this entry ID.
        after: Id<AuditLogEntryMarker>,
        /// Number of entries (1–100, default 50).
        limit: u8,
    }
}

impl GetAuditLog {
    /// Only entries of this event type.
    pub fn action_type(mut self, event: AuditLogEvent) -> Self {
        self.query
            .push(("action_type", u16::from(event).to_string()));
        self
    }
}

/// Async paginator over audit log entries, from [`Client::audit_log_iter`].
pub struct AuditLogEntries {
    client: Client,
    guild_id: Id<GuildMarker>,
    user_id: Option<Id<UserMarker>>,
    action_type: Option<AuditLogEvent>,
    before: Option<Id<AuditLogEntryMarker>>,
    remaining: Option<usize>,
    buffer: VecDeque<AuditLogEntry>,
    done: bool,
}

impl AuditLogEntries {
    /// Only entries made by this user.
    #[must_use]
    pub fn user_id(mut self, id: Id<UserMarker>) -> Self {
        self.user_id = Some(id);
        self
    }

    /// Only entries of this event type.
    #[must_use]
    pub fn action_type(mut self, event: AuditLogEvent) -> Self {
        self.action_type = Some(event);
        self
    }

    /// Only entries older than this one.
    #[must_use]
    pub fn before(mut self, id: Id<AuditLogEntryMarker>) -> Self {
        self.before = Some(id);
        self
    }

    /// Stop after yielding at most `max` entries.
    #[must_use]
    pub fn limit(mut self, max: usize) -> Self {
        self.remaining = Some(max);
        self
    }

    /// Next entry (newest to oldest), fetching another page when needed.
    /// Ends after the first error.
    pub async fn next(&mut self) -> Option<Result<AuditLogEntry, HttpError>> {
        if self.remaining == Some(0) {
            return None;
        }
        if self.buffer.is_empty() {
            if self.done {
                return None;
            }
            let page_size = self
                .remaining
                .map_or(100, |r| u8::try_from(r.min(100)).unwrap_or(100));
            let mut req = self.client.get_audit_log(self.guild_id).limit(page_size);
            if let Some(id) = self.user_id {
                req = req.user_id(id);
            }
            if let Some(event) = self.action_type {
                req = req.action_type(event);
            }
            if let Some(id) = self.before {
                req = req.before(id);
            }
            match req.await {
                Ok(page) => {
                    let entries = page.audit_log_entries;
                    self.done = entries.len() < usize::from(page_size);
                    if let Some(last) = entries.last() {
                        self.before = Some(last.id);
                    }
                    self.buffer.extend(entries);
                }
                Err(err) => {
                    self.done = true;
                    return Some(Err(err));
                }
            }
        }
        let entry = self.buffer.pop_front()?;
        if let Some(remaining) = &mut self.remaining {
            *remaining -= 1;
        }
        Some(Ok(entry))
    }
}

impl Client {
    /// Paginate backwards through a guild's audit log in batches of up to
    /// 100 entries. Needs `VIEW_AUDIT_LOG`.
    pub fn audit_log_iter(&self, guild_id: Id<GuildMarker>) -> AuditLogEntries {
        AuditLogEntries {
            client: self.clone(),
            guild_id,
            user_id: None,
            action_type: None,
            before: None,
            remaining: None,
            buffer: VecDeque::new(),
            done: false,
        }
    }

    /// `GET /guilds/{guild_id}/audit-logs`. Needs `VIEW_AUDIT_LOG`.
    pub fn get_audit_log(&self, guild_id: Id<GuildMarker>) -> GetAuditLog {
        GetAuditLog::new(self, Route::raw("/guilds/{guild_id}/audit-logs", guild_id))
    }
}
