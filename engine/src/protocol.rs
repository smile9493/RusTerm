use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const PROTOCOL_VERSION: u32 = 1;
pub const PARSE_ERROR: i32 = -32700;
pub const METHOD_NOT_FOUND: i32 = -32601;
pub const INVALID_PARAMS: i32 = -32602;
pub const INTERNAL_ERROR: i32 = -32603;
pub const SESSION_ERROR: i32 = -32000;

#[derive(Debug, Deserialize)]
pub struct Request {
    #[serde(default)]
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Serialize)]
struct ErrorBody {
    code: i32,
    message: String,
}

#[derive(Debug, Serialize)]
struct Response {
    id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<ErrorBody>,
}

pub fn ok_response(id: Option<Value>, result: Value) -> String {
    serialize(Response {
        id: id.unwrap_or(Value::Null),
        result: Some(result),
        error: None,
    })
}

pub fn error_response(id: Option<Value>, code: i32, message: &str) -> String {
    serialize(Response {
        id: id.unwrap_or(Value::Null),
        result: None,
        error: Some(ErrorBody {
            code,
            message: message.to_string(),
        }),
    })
}

/// 引擎主动推送给前端的事件消息
pub fn event(name: &str, data: Value) -> String {
    json!({"event": name, "data": data}).to_string()
}

fn serialize(resp: Response) -> String {
    serde_json::to_string(&resp).unwrap_or_else(|_| {
        format!(
            "{{\"id\":null,\"error\":{{\"code\":{INTERNAL_ERROR},\"message\":\"serialize failed\"}}}}"
        )
    })
}
