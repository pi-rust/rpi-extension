//! Per-request MCP metadata. Never update legacy initialization or capabilities.
use super::*;

pub(crate) const VERSION: &str = "2026-07-28";
pub(crate) const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
const SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";

pub(crate) fn is_modern(method: &str, params: &Value) -> bool {
    let meta = &params["_meta"];
    method == "server/discover"
        || meta.get(VERSION_KEY).is_some()
        || meta.get(CAPABILITIES).is_some()
}

pub(crate) fn complete(mut result: Value, cacheable: bool) -> Value {
    result["resultType"] = json!("complete");
    result["_meta"][SERVER_INFO] = json!({"name":SERVER_NAME,"version":env!("CARGO_PKG_VERSION")});
    if cacheable {
        result["ttlMs"] = json!(0);
        result["cacheScope"] = json!("private");
    }
    result
}

fn versions() -> Value {
    json!(std::iter::once(VERSION)
        .chain(SUPPORTED_PROTOCOLS.iter().copied())
        .collect::<Vec<_>>())
}

/// Return a terminal response for metadata errors and host-independent methods.
/// Only tool execution and resource reads need a native backend.
pub(crate) fn preflight(id: &Value, method: &str, params: &Value) -> Option<Value> {
    let invalid = |message| {
        Some(error_response(
            id.clone(),
            RpcError::invalid_params(message),
        ))
    };
    if !(id.is_string() || id.is_i64() || id.is_u64()) {
        return Some(error_response(
            Value::Null,
            RpcError::invalid_request("invalid request ID"),
        ));
    }
    let meta = &params["_meta"];
    let Some(version) = meta[VERSION_KEY].as_str() else {
        return invalid("missing protocolVersion in params._meta");
    };
    if !meta[CAPABILITIES].is_object() {
        return invalid("missing clientCapabilities in params._meta");
    }
    if version != VERSION {
        return Some(json!({"jsonrpc":"2.0","id":id,"error":{
            "code":-32022,"message":"Unsupported protocol version",
            "data":{"requested":version,"supported":versions()}
        }}));
    }
    if params.get("inputResponses").is_some() || params.get("requestState").is_some() {
        return invalid("this server does not issue multi-round input requests");
    }
    let result = match method {
        "server/discover" => {
            json!({"supportedVersions":versions(),"capabilities":{"tools":{},"resources":{}}})
        }
        "tools/list" => json!({"tools":tool_definitions()}),
        "resources/list" => json!({"resources":resource_definitions()}),
        "resources/templates/list" => json!({"resourceTemplates":[]}),
        "tools/call" | "resources/read" => return None,
        _ => {
            return Some(error_response(
                id.clone(),
                RpcError::method_not_found(method),
            ))
        }
    };
    Some(ok_response(id.clone(), complete(result, true)))
}
