//! MCP 2026-07-28 client messages. Protocol selection is explicit so starting
//! a legacy server never sends it an unexpected pre-initialize request.
use crate::{connection::response_result, ClientIdentity, Response, ServerInfo};
use serde_json::{json, Value};

pub const MODERN_PROTOCOL_VERSION: &str = "2026-07-28";

pub(crate) fn selected(version: Option<&Value>) -> Result<bool, String> {
    match version {
        None => Ok(false),
        Some(v) if v == MODERN_PROTOCOL_VERSION => Ok(true),
        Some(v) if v == crate::PROTOCOL_VERSION => Ok(false),
        _ => Err("unsupported MCP protocolVersion".into()),
    }
}

pub(crate) fn metadata(client: &ClientIdentity) -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": MODERN_PROTOCOL_VERSION,
        "io.modelcontextprotocol/clientCapabilities": {},
        "io.modelcontextprotocol/clientInfo": {"name":client.name, "version":client.version}
    })
}

pub(crate) fn validate(response: Response) -> Result<Response, String> {
    if let Some(result) = &response.result {
        match result["resultType"].as_str() {
            Some("complete") => (),
            Some("input_required") => {
                return Err(
                    "MCP server requires additional input; multi-round requests are not enabled"
                        .into(),
                )
            }
            _ => return Err("missing or unsupported MCP resultType".into()),
        }
    }
    Ok(response)
}

pub(crate) fn discover(response: Response) -> Result<ServerInfo, String> {
    let result = response_result(validate(response)?)?;
    if !result["supportedVersions"]
        .as_array()
        .is_some_and(|versions| versions.iter().any(|v| v == MODERN_PROTOCOL_VERSION))
    {
        return Err("MCP server/discover did not advertise 2026-07-28".into());
    }
    if !result["capabilities"].is_object() {
        return Err("MCP discovery response has no capabilities".into());
    }
    let info = &result["_meta"]["io.modelcontextprotocol/serverInfo"];
    Ok(ServerInfo {
        protocol_version: MODERN_PROTOCOL_VERSION.into(),
        name: info["name"].as_str().unwrap_or("unknown").into(),
        version: info["version"].as_str().unwrap_or("unknown").into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modern_discovery_requires_a_shared_version_and_complete_result() {
        let response = |result| Response {
            jsonrpc: "2.0".into(),
            id: 1,
            result: Some(result),
            error: None,
        };
        for result in [
            json!({}),
            json!({"resultType":"input_required"}),
            json!({"resultType":"future"}),
        ] {
            assert!(validate(response(result)).is_err());
        }
        assert!(discover(response(
            json!({"resultType":"complete","supportedVersions":["2099-01-01"],"capabilities":{}})
        ))
        .is_err());
    }
}
