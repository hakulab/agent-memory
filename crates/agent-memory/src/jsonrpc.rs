//! JSON-RPC 2.0 wire types and newline-delimited stdio framing.

use std::fmt;
use std::io::{self, BufRead, Write};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// JSON-RPC protocol version identifier.
pub const JSONRPC_VERSION: &str = "2.0";

/// Standard JSON-RPC error code for invalid JSON payloads.
pub const PARSE_ERROR: i64 = -32_700;

/// Standard JSON-RPC error code for malformed request objects.
pub const INVALID_REQUEST: i64 = -32_600;

/// Standard JSON-RPC error code for unknown methods.
pub const METHOD_NOT_FOUND: i64 = -32_601;

/// Standard JSON-RPC error code for invalid method parameters.
pub const INVALID_PARAMS: i64 = -32_602;

/// Standard JSON-RPC error code for internal server errors.
pub const INTERNAL_ERROR: i64 = -32_603;

/// Incoming JSON-RPC 2.0 request or notification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub jsonrpc: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    pub method: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

impl Request {
    /// Returns `true` when this message carries no `id` and expects no response.
    pub const fn is_notification(&self) -> bool {
        self.id.is_none()
    }
}

/// Outgoing JSON-RPC 2.0 response envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Response {
    pub jsonrpc: String,
    pub id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

impl Response {
    /// Builds a successful JSON-RPC 2.0 response.
    pub fn ok(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_owned(),
            id,
            result: Some(result),
            error: None,
        }
    }

    /// Builds an error JSON-RPC 2.0 response.
    pub fn err(id: Value, error: RpcError) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_owned(),
            id,
            result: None,
            error: Some(error),
        }
    }
}

/// Structured JSON-RPC 2.0 error object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl RpcError {
    /// Constructs an error with an explicit JSON-RPC error code and message.
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    /// Constructs a [`PARSE_ERROR`] error.
    pub fn parse_error(message: impl Into<String>) -> Self {
        Self::new(PARSE_ERROR, message)
    }

    /// Constructs an [`INVALID_REQUEST`] error.
    pub fn invalid_request(message: impl Into<String>) -> Self {
        Self::new(INVALID_REQUEST, message)
    }

    /// Constructs a [`METHOD_NOT_FOUND`] error naming `method`.
    pub fn method_not_found(method: &str) -> Self {
        Self::new(METHOD_NOT_FOUND, format!("method not found: {method}"))
    }

    /// Constructs an [`INVALID_PARAMS`] error.
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(INVALID_PARAMS, message)
    }

    /// Constructs an [`INTERNAL_ERROR`] error.
    pub fn internal_error(message: impl Into<String>) -> Self {
        Self::new(INTERNAL_ERROR, message)
    }
}

impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "JSON-RPC error {}: {}", self.code, self.message)
    }
}

impl std::error::Error for RpcError {}

/// Reads the next non-empty line from `reader`, returning `Ok(None)` on EOF.
pub fn read_line<R: BufRead>(reader: &mut R) -> io::Result<Option<String>> {
    let mut line = String::new();
    loop {
        line.clear();
        let bytes = reader.read_line(&mut line)?;
        if bytes == 0 {
            return Ok(None);
        }
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            return Ok(Some(trimmed.to_owned()));
        }
    }
}

/// Serializes `message` as compact JSON followed by a newline and flushes `writer`.
pub fn write_message<W: Write, T: Serialize + ?Sized>(
    writer: &mut W,
    message: &T,
) -> io::Result<()> {
    let encoded = serde_json::to_string(message)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    writer.write_all(encoded.as_bytes())?;
    writer.write_all(b"\n")?;
    writer.flush()
}

/// Parses and validates one JSON-RPC 2.0 request line, returning an error [`Response`] on failure.
#[expect(
    clippy::result_large_err,
    reason = "Response embeds serde_json::Value fields and callers serialize it directly"
)]
pub fn parse_request(line: &str) -> Result<Request, Response> {
    let value: Value = serde_json::from_str(line).map_err(|err| {
        Response::err(
            Value::Null,
            RpcError::parse_error(format!("invalid JSON: {err}")),
        )
    })?;

    let Some(obj) = value.as_object() else {
        return Err(Response::err(
            Value::Null,
            RpcError::invalid_request("request must be a JSON object"),
        ));
    };

    let fallback_id = match obj.get("id") {
        None => Value::Null,
        Some(id @ (Value::String(_) | Value::Number(_))) => id.clone(),
        Some(_) => {
            return Err(Response::err(
                Value::Null,
                RpcError::invalid_request("id must be a string or number"),
            ));
        }
    };
    let request: Request = serde_json::from_value(value).map_err(|err| {
        Response::err(
            fallback_id.clone(),
            RpcError::invalid_request(format!("invalid JSON-RPC request: {err}")),
        )
    })?;

    if request.jsonrpc != JSONRPC_VERSION {
        return Err(Response::err(
            request.id.unwrap_or(Value::Null),
            RpcError::invalid_request("jsonrpc must be \"2.0\""),
        ));
    }

    if request.method.trim().is_empty() {
        return Err(Response::err(
            request.id.unwrap_or(Value::Null),
            RpcError::invalid_request("method must not be empty"),
        ));
    }

    Ok(request)
}

/// Deserializes optional JSON-RPC `params`, falling back to `T::default()` when absent or `null`.
pub fn parse_optional_params<T: DeserializeOwned + Default>(
    method: &str,
    params: Option<Value>,
) -> Result<T, RpcError> {
    match params {
        None | Some(Value::Null) => Ok(T::default()),
        Some(value) => serde_json::from_value(value).map_err(|err| {
            RpcError::invalid_params(format!("invalid params for `{method}`: {err}"))
        }),
    }
}

/// Deserializes required JSON-RPC `params`, returning [`INVALID_PARAMS`] when missing or invalid.
pub fn parse_required_params<T: DeserializeOwned>(
    method: &str,
    params: Option<Value>,
) -> Result<T, RpcError> {
    let Some(raw) = params else {
        return Err(RpcError::invalid_params(format!(
            "missing params for `{method}`"
        )));
    };
    serde_json::from_value(raw)
        .map_err(|err| RpcError::invalid_params(format!("invalid params for `{method}`: {err}")))
}

/// Serializes `payload` into a successful [`Response`], or an internal error response on failure.
pub fn encode_ok<T: Serialize>(id: Value, payload: &T) -> Response {
    match serde_json::to_value(payload) {
        Ok(value) => Response::ok(id, value),
        Err(err) => Response::err(
            id,
            RpcError::internal_error(format!("failed to serialize response: {err}")),
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use serde_json::json;

    use super::*;

    #[derive(Debug, Default, PartialEq, Eq, Deserialize)]
    struct SampleParams {
        #[serde(default)]
        flag: bool,
    }

    #[test]
    fn read_line_skips_blank_lines_and_returns_none_at_eof() {
        let mut cursor = Cursor::new(b"\n  \r\n{\"jsonrpc\":\"2.0\",\"method\":\"ping\"}\n\n");

        let first = read_line(&mut cursor).unwrap();
        let second = read_line(&mut cursor).unwrap();

        assert_eq!(
            first.as_deref(),
            Some("{\"jsonrpc\":\"2.0\",\"method\":\"ping\"}")
        );
        assert_eq!(second, None);
    }

    #[test]
    fn write_message_emits_compact_ndjson_line() {
        let mut buf = Vec::new();
        let response = Response::ok(json!(1), json!({ "ok": true }));

        write_message(&mut buf, &response).unwrap();

        let text = String::from_utf8(buf).unwrap();
        assert!(text.ends_with('\n'));
        assert_eq!(text.lines().count(), 1);
        let decoded: Response = serde_json::from_str(text.trim()).unwrap();
        assert_eq!(decoded, response);
    }

    #[test]
    fn parse_request_accepts_requests_and_notifications() {
        let req_line = r#"{"jsonrpc":"2.0","id":7,"method":"ping","params":{"ok":true}}"#;
        let notification_line = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;

        let req = parse_request(req_line).unwrap();
        let notification = parse_request(notification_line).unwrap();

        assert_eq!(req.id, Some(json!(7)));
        assert_eq!(req.method, "ping");
        assert!(!req.is_notification());
        assert!(notification.is_notification());
    }

    #[test]
    fn parse_request_rejects_malformed_json_and_invalid_envelopes() {
        let cases = [
            ("{not json", PARSE_ERROR, Value::Null),
            ("[]", INVALID_REQUEST, Value::Null),
            (
                r#"{"jsonrpc":"1.0","id":2,"method":"ping"}"#,
                INVALID_REQUEST,
                json!(2),
            ),
            (
                r#"{"jsonrpc":"2.0","id":"abc","method":"   "}"#,
                INVALID_REQUEST,
                json!("abc"),
            ),
            (r#"{"jsonrpc":"2.0","id":3}"#, INVALID_REQUEST, json!(3)),
            (
                r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#,
                INVALID_REQUEST,
                Value::Null,
            ),
            (
                r#"{"jsonrpc":"2.0","id":{},"method":"ping"}"#,
                INVALID_REQUEST,
                Value::Null,
            ),
        ];

        for (line, expected_code, expected_id) in cases {
            let err_response = parse_request(line).unwrap_err();

            assert_eq!(
                err_response.id, expected_id,
                "unexpected response id for `{line}`"
            );
            assert_eq!(
                err_response.error.as_ref().map(|e| e.code),
                Some(expected_code),
                "unexpected error code for `{line}`"
            );
        }
    }

    #[test]
    fn parse_optional_params_defaults_when_missing_or_null_and_rejects_invalid_types() {
        let missing: SampleParams = parse_optional_params("demo", None).unwrap();
        let null: SampleParams = parse_optional_params("demo", Some(Value::Null)).unwrap();
        let valid: SampleParams =
            parse_optional_params("demo", Some(json!({ "flag": true }))).unwrap();
        let invalid = parse_optional_params::<SampleParams>("demo", Some(json!({ "flag": "yes" })));

        assert_eq!(missing, SampleParams { flag: false });
        assert_eq!(null, SampleParams { flag: false });
        assert_eq!(valid, SampleParams { flag: true });
        assert_eq!(invalid.unwrap_err().code, INVALID_PARAMS);
    }

    #[test]
    fn parse_required_params_rejects_missing_or_invalid_and_accepts_valid() {
        let missing = parse_required_params::<SampleParams>("demo", None);
        let invalid = parse_required_params::<SampleParams>("demo", Some(json!({ "flag": 123 })));
        let valid: SampleParams =
            parse_required_params("demo", Some(json!({ "flag": true }))).unwrap();

        let missing_err = missing.unwrap_err();
        assert_eq!(missing_err.code, INVALID_PARAMS);
        assert!(missing_err.message.contains("missing params for `demo`"));
        assert_eq!(invalid.unwrap_err().code, INVALID_PARAMS);
        assert_eq!(valid, SampleParams { flag: true });
    }
}
