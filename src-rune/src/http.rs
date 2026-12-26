//! Requests to the app's backend (backend/), by route: blocking, so call them off the UI thread.
//! Bodies are JSON; an error carries a message.

use crate::backend::Reply;
use serde_json::Value;

#[derive(Clone, Debug)]
pub struct ApiError {
    /// The HTTP-style status of the refusal (400, 404, 409, …); 0 for an answer of the wrong kind.
    pub status: u16,
    pub message: String,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

pub type ApiResult = Result<Value, ApiError>;

fn request(method: &str, path: &str, body: Option<&Value>) -> ApiResult {
    match crate::server::backend().handle(method, path, body)? {
        Reply::Json(v) => Ok(v),
        Reply::Bytes(_) => Err(ApiError { status: 0, message: "not JSON".into() }),
    }
}

pub fn get(path: &str) -> ApiResult {
    request("GET", path, None)
}

pub fn post(path: &str, body: &Value) -> ApiResult {
    request("POST", path, Some(body))
}

pub fn put(path: &str, body: &Value) -> ApiResult {
    request("PUT", path, Some(body))
}

/// Raw bytes of a GET (images such as spectrograms).
pub fn get_bytes(path: &str) -> Result<Vec<u8>, ApiError> {
    match crate::server::backend().handle("GET", path, None)? {
        Reply::Bytes(b) => Ok(b),
        Reply::Json(_) => Err(ApiError { status: 0, message: "not bytes".into() }),
    }
}

/// Percent-encodes a query value.
pub fn query_escape(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
