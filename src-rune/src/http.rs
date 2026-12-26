//! Requests to the backend (blocking: call them off the UI thread): the app's own (backend/), or with
//! CRATIFY_ATTACH=1 a Python server on CRATIFY_PORT. Bodies are JSON; an error carries a message.

use serde_json::Value;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct ApiError {
    /// 0 when the server could not be reached.
    pub status: u16,
    pub message: String,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

pub type ApiResult = Result<Value, ApiError>;

fn request(method: &str, path: &str, body: Option<&Value>, timeout: Duration) -> ApiResult {
    if !crate::server::attach() {
        return match crate::server::backend().handle(method, path, body)? {
            crate::backend::Reply::Json(v) => Ok(v),
            crate::backend::Reply::Bytes(_) => Err(ApiError { status: 0, message: "not JSON".into() }),
        };
    }
    let port = crate::server::port();
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let unreachable = |e: std::io::Error| ApiError { status: 0, message: e.to_string() };
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).map_err(unreachable)?;
    s.set_read_timeout(Some(timeout)).ok();
    let payload = body.map(|b| b.to_string()).unwrap_or_default();
    let mut head = format!("{method} {path} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
    if body.is_some() {
        head.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", payload.len()));
    }
    head.push_str("\r\n");
    s.write_all(head.as_bytes()).map_err(unreachable)?;
    s.write_all(payload.as_bytes()).map_err(unreachable)?;
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).map_err(unreachable)?;
    let split = buf.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(|| ApiError { status: 0, message: "bad response".into() })?;
    let head = String::from_utf8_lossy(&buf[..split]);
    let status: u16 = head.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let body = &buf[split + 4..];
    let value: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    if (200..300).contains(&status) {
        Ok(value)
    } else {
        let message = value.get("error").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| head.lines().next().unwrap_or("").to_string());
        Err(ApiError { status, message })
    }
}

pub fn get(path: &str) -> ApiResult {
    request("GET", path, None, Duration::from_secs(120))
}

pub fn post(path: &str, body: &Value) -> ApiResult {
    request("POST", path, Some(body), Duration::from_secs(600))
}

pub fn put(path: &str, body: &Value) -> ApiResult {
    request("PUT", path, Some(body), Duration::from_secs(60))
}

/// Raw bytes of a GET (images such as spectrograms).
#[allow(dead_code)]
pub fn get_bytes(path: &str) -> Result<Vec<u8>, ApiError> {
    if !crate::server::attach() {
        return match crate::server::backend().handle("GET", path, None)? {
            crate::backend::Reply::Bytes(b) => Ok(b),
            crate::backend::Reply::Json(_) => Err(ApiError { status: 0, message: "not bytes".into() }),
        };
    }
    let port = crate::server::port();
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let unreachable = |e: std::io::Error| ApiError { status: 0, message: e.to_string() };
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).map_err(unreachable)?;
    s.set_read_timeout(Some(Duration::from_secs(120))).ok();
    write!(s, "GET {path} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").map_err(unreachable)?;
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).map_err(unreachable)?;
    let split = buf.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(|| ApiError { status: 0, message: "bad response".into() })?;
    let status: u16 = String::from_utf8_lossy(&buf[..split]).split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    if (200..300).contains(&status) { Ok(buf[split + 4..].to_vec()) } else { Err(ApiError { status, message: format!("HTTP {status}") }) }
}

/// Percent-encodes a query value.
#[allow(dead_code)]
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
