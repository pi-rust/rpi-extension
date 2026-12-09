use std::{sync::Arc, time::Duration};

use rpi_extcore::{
    host::HostSession,
    service::{self, MessagePageQuery, Service},
};
use serde_json::{json, Value};

use crate::remote::RemoteSession;

pub(crate) const RELOAD_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Clone)]
pub enum Session {
    Local {
        service: Arc<Service>,
        host: Arc<HostSession>,
        id: String,
    },
    Remote(Arc<RemoteSession>),
}

impl Session {
    pub fn supports(&self, kind: &str) -> bool {
        match self {
            Self::Local { host, .. } => {
                let ready = host.ready();
                ready["supportedCommands"].is_null() || host.supports_command(kind)
            }
            Self::Remote(_) => true,
        }
    }

    pub async fn command(&self, mut request: Value) -> Result<Value, String> {
        let kind = request["type"]
            .as_str()
            .ok_or("missing command name")?
            .to_owned();
        if !self.supports(&kind) {
            return Err(format!("This RPC host does not support {kind}"));
        }
        match self {
            Self::Local { service, host, id }
                if rpi_extcore::protocol::SUPPORTED_COMMANDS.contains(&kind.as_str()) =>
            {
                let command = serde_json::from_value(request).map_err(|error| error.to_string())?;
                let (kind, mut reply) = service::command(service, id.clone(), command).await;
                if kind != rpi_extcore::reply::ReplyKind::Success || reply["success"] != true {
                    return Err(reply["error"]
                        .as_str()
                        .unwrap_or("native RPC command failed")
                        .to_owned());
                }
                Ok(reply.get_mut("data").map(Value::take).unwrap_or_default())
            }
            Self::Local { host, .. } => {
                let params = request.as_object_mut().expect("command is an object");
                params.remove("type");
                let timeout = if kind == "reload_resources" {
                    RELOAD_TIMEOUT
                } else {
                    Duration::from_secs(30)
                };
                host.command(&kind, request, timeout).await
            }
            Self::Remote(session) => session.command(request).await,
        }
    }

    pub async fn submit_prompt(
        &self,
        mut request: Value,
        delivery: Option<&str>,
    ) -> Result<Value, String> {
        if let Some(delivery) = delivery {
            if let Self::Local { host, .. } = self {
                if host.ready()["semantics"]["promptStreamingBehavior"] != "v1" {
                    let text = request["message"]
                        .as_str()
                        .ok_or("This RPC host cannot queue images during a run")?;
                    let mut reply = self
                        .command(json!({"type":"queue_message",
                        "message":text,"deliverAs":delivery}))
                        .await?;
                    if reply["accepted"] == true {
                        reply["disposition"] = json!("queued");
                    }
                    return Ok(reply);
                }
            }
            request["streamingBehavior"] = json!(delivery);
        }
        self.command(request).await
    }

    pub async fn older(&self, before: String) -> Result<(Vec<Value>, Option<String>), String> {
        if let Self::Local { service, id, .. } = self {
            let result = service::message_page(
                service,
                id,
                MessagePageQuery {
                    before_id: Some(before),
                    ..Default::default()
                },
            )
            .await
            .map_err(|(_, error)| {
                error["error"]
                    .as_str()
                    .unwrap_or("history request failed")
                    .to_owned()
            })?;
            let page = result.page;
            return Ok((
                page.messages,
                page.has_more.then_some(page.first_id).flatten(),
            ));
        }
        let data = self
            .command(json!({"type":"get_messages","beforeId":before,"limit":80}))
            .await?;
        let page = rpi_extcore::history::page::validate_page(data, Some(&before), 80, None)?;
        Ok((
            page.messages,
            page.has_more.then_some(page.first_id).flatten(),
        ))
    }

    pub async fn abort(&self) -> Result<(), String> {
        match self {
            Self::Local { host, .. } => host.abort_run().await,
            Self::Remote(_) => self.command(json!({"type":"abort"})).await.map(|_| ()),
        }
    }
}
