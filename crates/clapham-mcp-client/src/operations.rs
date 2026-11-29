//! Copyright (c) Scott A Dixon
//! A Clapham server's operation catalogue, under its catalogue extension.
use crate::clock::{deadline_after, timeout_at};
use crate::{McpConnection, McpError, wire};
use clapham::{Child, Operation, Resolution};
use rmcp::model::*;
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub(crate) const CATALOGUE_EXTENSION: &str = "io.github.thirtytwobits.clapham/catalogue";
pub(crate) const RESOLVE_EXTENSION: &str = "io.github.thirtytwobits.clapham/catalogue/resolve";

impl McpConnection {
    /// The operation descriptors a Clapham server admits to this connection's grant from its
    /// selection, whether or not the selection exposes `clapham.describe`.
    ///
    /// Pages, catalogue bytes and the operation count are bounded by the connection's
    /// `Bounds`, and `operation_timeout` covers the whole catalogue. An abandoned or expired
    /// read closes the connection, so its request state cannot outlive it.
    pub async fn operations(&self) -> Result<Vec<Operation>, McpError> {
        let limit = self.0.config.bounds.tools;
        let mut operations = Vec::new();
        self.pages(CATALOGUE_EXTENSION, json!({}), |value| {
            let page: Vec<Operation> =
                serde_json::from_value(value.get("operations").cloned().unwrap_or_default())
                    .map_err(|_| McpError::Protocol)?;
            operations.extend(page);
            if operations.len() > limit {
                return Err(McpError::Limit);
            }
            Ok(())
        })
        .await?;
        Ok(operations)
    }

    /// Whether the server declared the resolve extension in `server/discover`.
    pub fn resolves(&self) -> bool {
        self.0.service.peer().peer_info().is_some_and(|info| {
            info.capabilities
                .extensions
                .as_ref()
                .is_some_and(|extensions| extensions.contains_key(RESOLVE_EXTENSION))
        })
    }

    /// The deepest node along `path` that a Clapham server admits to this connection's
    /// grant, with its descriptor when it is an operation and all its admitted children.
    ///
    /// Bounds and deadlines apply as for [`Self::operations`]. Without the extension
    /// declared, this fails as a method-not-found invocation error, as a request would.
    pub async fn resolve(&self, path: &[String]) -> Result<Resolution, McpError> {
        if !self.resolves() {
            return Err(McpError::Invocation(ErrorCode::METHOD_NOT_FOUND.0));
        }
        let limit = self.0.config.bounds.tools;
        let mut node: Option<(usize, Option<Operation>)> = None;
        let mut children: Vec<Child> = Vec::new();
        self.pages(RESOLVE_EXTENSION, json!({"path":path}), |value| {
            if node.is_none() {
                let depth = value
                    .get("depth")
                    .and_then(Value::as_u64)
                    .and_then(|depth| usize::try_from(depth).ok())
                    .filter(|depth| *depth <= path.len())
                    .ok_or(McpError::Protocol)?;
                let operation: Option<Operation> = match value.get("operation") {
                    None => None,
                    Some(operation) => Some(
                        serde_json::from_value(operation.clone())
                            .map_err(|_| McpError::Protocol)?,
                    ),
                };
                // The node's descriptor must be the operation the path names.
                if operation
                    .as_ref()
                    .is_some_and(|operation| operation.name.as_str() != path[..depth].join("."))
                {
                    return Err(McpError::Protocol);
                }
                node = Some((depth, operation));
            }
            let page: Vec<Child> =
                serde_json::from_value(value.get("children").cloned().ok_or(McpError::Protocol)?)
                    .map_err(|_| McpError::Protocol)?;
            children.extend(page);
            if children.len() > limit {
                return Err(McpError::Limit);
            }
            Ok(())
        })
        .await?;
        let (depth, operation) = node.ok_or(McpError::Protocol)?;
        Ok(Resolution {
            depth,
            operation,
            children,
        })
    }

    /// Read every page of a catalogue extension request, passing each result to `page`.
    async fn pages(
        &self,
        method: &'static str,
        first: Value,
        mut page: impl FnMut(&Value) -> Result<(), McpError>,
    ) -> Result<(), McpError> {
        self.check()?;
        let clock = self.0.config.clock.clone();
        let deadline = deadline_after(clock.as_ref(), self.0.config.operation_timeout);
        let _ticket = self.0.admitted.try_acquire().map_err(|_| McpError::Busy)?;
        let mut cancel_on_drop = None;
        let work = async {
            let _active = self
                .0
                .active
                .acquire()
                .await
                .map_err(|_| McpError::Transport)?;
            // Raw catalogue requests have no cancellation of their own.
            cancel_on_drop = Some(self.0.state.stop.clone().drop_guard());
            let limits = &self.0.config.bounds;
            let mut cursor: Option<String> = None;
            let mut cursors = BTreeSet::new();
            let mut bytes = 0usize;
            for index in 0..limits.pages {
                let params = match &cursor {
                    Some(cursor) => json!({"cursor":cursor}),
                    None => first.clone(),
                };
                let request =
                    ClientRequest::CustomRequest(CustomRequest::new(method, Some(params)));
                let response = self
                    .0
                    .service
                    .peer()
                    .send_request(request)
                    .await
                    .map_err(McpError::from_service)?;
                let value = serde_json::to_value(response).map_err(|_| McpError::Protocol)?;
                let value = value.get("claphamOperations").ok_or(McpError::Protocol)?;
                bytes = bytes
                    .checked_add(wire::encode(value, limits.catalogue_bytes)?.len())
                    .filter(|bytes| *bytes <= limits.catalogue_bytes)
                    .ok_or(McpError::Limit)?;
                page(value)?;
                cursor = match value.get("nextCursor") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(cursor)) => Some(cursor.clone()),
                    _ => return Err(McpError::Protocol),
                };
                match &cursor {
                    Some(cursor)
                        if !cursors.insert(cursor.clone()) || index + 1 == limits.pages =>
                    {
                        return Err(McpError::Limit);
                    }
                    Some(_) => {}
                    None => return Ok(()),
                }
            }
            Err(McpError::Limit)
        };
        let result = timeout_at(clock.as_ref(), deadline, work).await;
        if let Some(guard) = cancel_on_drop {
            guard.disarm();
        }
        result.unwrap_or_else(|_| {
            self.0.state.fail(McpError::Timeout);
            Err(McpError::Timeout)
        })
    }
}
