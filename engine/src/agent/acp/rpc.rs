//! JSON-RPC 2.0 framing for ACP: one JSON object per line over the agent's
//! stdio. Pure: parsing incoming lines and building outgoing ones.

use serde_json::{Value, json};

/// A request or notification id as the peer sent it; echoed back verbatim.
pub type RpcId = Value;

/// A JSON-RPC error object.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

/// One decoded line from the agent.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    /// The agent asks the client for something and waits for a response.
    Request {
        id: RpcId,
        method: String,
        params: Value,
    },
    /// A one-way message.
    Notification { method: String, params: Value },
    /// The answer to a request the client sent.
    Response {
        id: i64,
        result: Result<Value, RpcError>,
    },
}

/// Decode one line. Anything that is not a JSON-RPC object (log noise an
/// agent prints on stdout) is `None`.
pub fn parse_line(line: &str) -> Option<Incoming> {
    let value: Value = serde_json::from_str(line.trim()).ok()?;
    let object = value.as_object()?;
    let method = object.get("method").and_then(Value::as_str);
    let params = object.get("params").cloned().unwrap_or(Value::Null);
    match (method, object.get("id")) {
        (Some(method), Some(id)) if !id.is_null() => Some(Incoming::Request {
            id: id.clone(),
            method: method.to_string(),
            params,
        }),
        (Some(method), _) => Some(Incoming::Notification {
            method: method.to_string(),
            params,
        }),
        (None, Some(id)) => {
            let id = id.as_i64()?;
            let result = match object.get("error") {
                Some(error) => Err(RpcError {
                    code: error.get("code").and_then(Value::as_i64).unwrap_or(0),
                    message: error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                }),
                None => Ok(object.get("result").cloned().unwrap_or(Value::Null)),
            };
            Some(Incoming::Response { id, result })
        }
        (None, None) => None,
    }
}

/// An outgoing request line, newline-terminated.
pub fn request(id: i64, method: &str, params: Value) -> String {
    line(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
}

/// An outgoing notification line, newline-terminated.
pub fn notification(method: &str, params: Value) -> String {
    line(json!({"jsonrpc": "2.0", "method": method, "params": params}))
}

/// A success response to the agent's request `id`.
pub fn response(id: &RpcId, result: Value) -> String {
    line(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

/// An error response to the agent's request `id`.
pub fn error_response(id: &RpcId, code: i64, message: &str) -> String {
    line(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}))
}

/// The "method not found" code.
pub const METHOD_NOT_FOUND: i64 = -32601;

fn line(value: Value) -> String {
    let mut text = value.to_string();
    text.push('\n');
    text
}
