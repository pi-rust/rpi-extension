//! Read one bounded page from a live native transcript.
use super::Service;
use crate::{
    history::page::{validate_page, BranchAnchor, MessagePage, MAX_PAGE_MESSAGES},
    reply::{failure, ReplyKind, ServiceResult},
};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Clone, Debug)]
pub struct MessagePageQuery {
    /// Number of committed messages requested, from 1 through 128.
    pub limit: usize,
    /// Read messages strictly before this native transcript entry.
    pub before_id: Option<String>,
    /// If supplied, bind the page to the host that issued the cursor.
    pub expected_epoch: Option<Uuid>,
    /// If supplied, reject changes to the branch since the preceding page.
    pub expected_anchor: Option<BranchAnchor>,
}

impl Default for MessagePageQuery {
    fn default() -> Self {
        Self {
            limit: 80,
            before_id: None,
            expected_epoch: None,
            expected_anchor: None,
        }
    }
}

#[derive(Debug)]
pub struct SessionMessagePage {
    pub page: MessagePage,
    pub event_epoch: Uuid,
}

/// Read a native `get_messages` page in oldest-first order. Continue before
/// `page.first_id` while `page.has_more`. For consistent continuation, pass
/// the previous host epoch and branch anchor, and restart on conflict.
pub async fn message_page(
    state: &Service,
    id: &str,
    query: MessagePageQuery,
) -> ServiceResult<SessionMessagePage> {
    if !(1..=MAX_PAGE_MESSAGES).contains(&query.limit)
        || query
            .before_id
            .as_deref()
            .is_some_and(|id| id.is_empty() || id.len() > 1024 || id.chars().any(char::is_control))
    {
        return Err(failure(
            ReplyKind::InvalidInput,
            "invalid message page limit or cursor",
        ));
    }
    state.check_session_admission(id).await?;
    let session = state
        .live_session(id)
        .await
        .ok_or_else(|| failure(ReplyKind::NotFound, "session not found"))?;
    let event_epoch = session.event_epoch();
    if query
        .expected_epoch
        .is_some_and(|expected| expected != event_epoch)
    {
        return Err(host_changed());
    }
    if !session.supports_command("get_messages") {
        return Err(failure(
            ReplyKind::Unsupported,
            "native host does not advertise get_messages",
        ));
    }
    state.touch_session(id).await;
    let mut request =
        json!({"type":"get_messages", "id":Uuid::new_v4().to_string(), "limit":query.limit});
    if let Some(cursor) = &query.before_id {
        request["beforeId"] = json!(cursor);
    }
    let mut response = session
        .send(request)
        .await
        .map_err(|error| failure(ReplyKind::HostUnavailable, &error))?;
    if !state
        .live_session(id)
        .await
        .is_some_and(|current| Arc::ptr_eq(&current, &session))
    {
        return Err(host_changed());
    }
    if response["success"] != true {
        let error = response["error"]
            .as_str()
            .unwrap_or("native get_messages failed");
        let kind = if error.starts_with("beforeId not found:") {
            ReplyKind::Conflict
        } else {
            ReplyKind::HostUnavailable
        };
        return Err(failure(kind, error));
    }
    let data = response
        .get_mut("data")
        .map(Value::take)
        .unwrap_or_default();
    let page = validate_page(data, query.before_id.as_deref(), query.limit, None)
        .map_err(|error| failure(ReplyKind::HostUnavailable, &error))?;
    if query
        .expected_anchor
        .as_ref()
        .is_some_and(|expected| expected != &page.anchor)
    {
        return Err(failure(
            ReplyKind::Conflict,
            "native transcript branch changed; reload the transcript",
        ));
    }
    Ok(SessionMessagePage { page, event_epoch })
}

fn host_changed() -> crate::reply::ServiceError {
    failure(
        ReplyKind::Conflict,
        "native session changed; reload the transcript",
    )
}

#[cfg(test)]
mod tests;
