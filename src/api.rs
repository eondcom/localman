//! 로컬 HTTP API — 설정에서 켜면 앱이 떠 있는 동안 127.0.0.1 에서만 듣는다.
//!
//!   GET  /api/health              → {"ok":true,"version":"…"}  (토큰 없이)
//!   GET  /api/tools               → 도구 목록 (이름·설명·입력 스키마)
//!   POST /api/tools/<이름>         → 본문 JSON 을 인자로 도구 실행
//!
//! 모든 요청(health 제외)에 `Authorization: Bearer <토큰>` 이 필요하다.
//! Host 가 127.0.0.1/localhost 가 아니면 거절한다 (DNS 리바인딩으로 브라우저가 대신 부르는 것을 막는다).

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use crate::domain::automation::{TOOLS, call};

pub const DEFAULT_PORT: u16 = 47810;
const MAX_BODY: usize = 1 << 20;
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_REQUEST_LINE: usize = 4096;
const MAX_CONCURRENT_CONNECTIONS: usize = 16;

static STOP: AtomicBool = AtomicBool::new(false);
static RUNNING: Mutex<Option<std::thread::JoinHandle<()>>> = Mutex::new(None);

struct ConnGuard(Arc<AtomicUsize>);
impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// 32자 무작위 토큰
pub fn new_token() -> String {
    use chacha20poly1305::aead::{OsRng, rand_core::RngCore};
    let mut b = [0u8; 16];
    OsRng.fill_bytes(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// 듣기 시작한다. 이미 듣고 있으면 멈추고 새 토큰으로 다시 시작한다.
pub fn start(port: u16, token: String) -> Result<(), String> {
    stop();
    let listener = TcpListener::bind(("127.0.0.1", port)).map_err(|e| format!("127.0.0.1:{port}: {e}"))?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    STOP.store(false, Ordering::SeqCst);
    let active = Arc::new(AtomicUsize::new(0));
    let handle = std::thread::spawn(move || {
        while !STOP.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((stream, _)) => {
                    let prev = active.fetch_add(1, Ordering::SeqCst);
                    if prev >= MAX_CONCURRENT_CONNECTIONS {
                        active.fetch_sub(1, Ordering::SeqCst);
                        let _ = respond(&stream, 503, json!({ "ok": false, "error": "too many concurrent connections" }));
                        continue;
                    }
                    let guard = ConnGuard(active.clone());
                    let token = token.clone();
                    std::thread::spawn(move || {
                        let _guard = guard;
                        let _ = serve(stream, port, &token);
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(150)),
                Err(_) => std::thread::sleep(Duration::from_millis(150)),
            }
        }
    });
    *RUNNING.lock().unwrap() = Some(handle);
    Ok(())
}

pub fn stop() {
    STOP.store(true, Ordering::SeqCst);
    if let Some(h) = RUNNING.lock().unwrap().take() {
        let _ = h.join();
    }
}

/// 길이가 같을 때 걸리는 시간이 내용과 상관없게 비교한다
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

struct Request {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

enum ReadErr {
    BadRequest(String),
    HeadersTooLarge,
    BodyTooLarge,
}

fn read_line_limited<R: BufRead>(r: &mut R, max_bytes: usize) -> Result<Option<String>, ReadErr> {
    let mut buf = Vec::new();
    let n = r
        .take((max_bytes + 1) as u64)
        .read_until(b'\n', &mut buf)
        .map_err(|e| ReadErr::BadRequest(e.to_string()))?;
    if n == 0 {
        return Ok(None);
    }
    if buf.len() > max_bytes || (!buf.ends_with(b"\n") && buf.len() == max_bytes) {
        return Err(ReadErr::HeadersTooLarge);
    }
    String::from_utf8(buf)
        .map(Some)
        .map_err(|_| ReadErr::BadRequest("non-utf8 header".into()))
}

fn read_request(stream: &TcpStream) -> Result<Request, ReadErr> {
    stream.set_read_timeout(Some(Duration::from_secs(10))).ok();
    stream.set_write_timeout(Some(Duration::from_secs(10))).ok();
    let mut r = BufReader::new(stream);
    let line = read_line_limited(&mut r, MAX_REQUEST_LINE)?
        .ok_or_else(|| ReadErr::BadRequest("empty request".into()))?;
    let mut total_header_bytes = line.len();
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("").to_string();
    if method.is_empty() || path.is_empty() {
        return Err(ReadErr::BadRequest("malformed request line".into()));
    }
    let mut headers = Vec::new();
    loop {
        let remaining = MAX_HEADER_BYTES.saturating_sub(total_header_bytes);
        if remaining == 0 {
            return Err(ReadErr::HeadersTooLarge);
        }
        let Some(h) = read_line_limited(&mut r, remaining)? else {
            break;
        };
        total_header_bytes += h.len();
        if total_header_bytes > MAX_HEADER_BYTES {
            return Err(ReadErr::HeadersTooLarge);
        }
        let h = h.trim_end_matches(&['\r', '\n'][..]);
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        } else {
            return Err(ReadErr::BadRequest("malformed header".into()));
        }
        if headers.len() > 100 {
            return Err(ReadErr::HeadersTooLarge);
        }
    }
    let len = match headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
    {
        Some((_, v)) => v
            .parse::<usize>()
            .map_err(|_| ReadErr::BadRequest("invalid content-length".into()))?,
        None => 0,
    };
    if len > MAX_BODY {
        return Err(ReadErr::BodyTooLarge);
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body).map_err(|e| ReadErr::BadRequest(e.to_string()))?;
    Ok(Request { method, path, headers, body })
}

fn respond(mut stream: &TcpStream, code: u16, body: Value) -> std::io::Result<()> {
    let reason = match code {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let text = serde_json::to_string(&body).unwrap_or_default();
    write!(
        stream,
        "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    )
}

fn serve(stream: TcpStream, port: u16, token: &str) -> std::io::Result<()> {
    let req = match read_request(&stream) {
        Ok(r) => r,
        Err(ReadErr::HeadersTooLarge) => return respond(&stream, 431, json!({ "ok": false, "error": "headers too large" })),
        Err(ReadErr::BodyTooLarge) => return respond(&stream, 413, json!({ "ok": false, "error": "body too large" })),
        Err(ReadErr::BadRequest(e)) => return respond(&stream, 400, json!({ "ok": false, "error": e })),
    };
    let host_ok = req
        .header("host")
        .is_some_and(|h| h == format!("127.0.0.1:{port}") || h == format!("localhost:{port}"));
    if !host_ok {
        return respond(&stream, 403, json!({ "ok": false, "error": "host not allowed" }));
    }
    let path = req.path.split('?').next().unwrap_or("");
    if req.method == "GET" && path == "/api/health" {
        return respond(&stream, 200, json!({ "ok": true, "version": env!("CARGO_PKG_VERSION") }));
    }
    let authed = req
        .header("authorization")
        .and_then(|v| v.strip_prefix("Bearer "))
        .is_some_and(|t| same(t.trim(), token));
    if !authed {
        return respond(&stream, 401, json!({ "ok": false, "error": "missing or wrong token (Authorization: Bearer <token>)" }));
    }
    match (req.method.as_str(), path) {
        ("GET", "/api/tools") => respond(
            &stream,
            200,
            json!({ "ok": true, "tools": TOOLS.iter().map(|t| json!({ "name": t.name, "description": t.description, "input": (t.schema)() })).collect::<Vec<_>>() }),
        ),
        ("POST", p) if p.starts_with("/api/tools/") => {
            let name = &p["/api/tools/".len()..];
            let args: Value = if req.body.iter().all(|b| b.is_ascii_whitespace()) {
                json!({})
            } else {
                match serde_json::from_slice(&req.body) {
                    Ok(v) => v,
                    Err(e) => return respond(&stream, 400, json!({ "ok": false, "error": format!("invalid JSON: {e}") })),
                }
            };
            match call(name, &args) {
                Ok(result) => respond(&stream, 200, json!({ "ok": true, "result": result })),
                Err(e) => respond(&stream, 400, json!({ "ok": false, "error": e })),
            }
        }
        _ => respond(&stream, 404, json!({ "ok": false, "error": "not found" })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(port: u16, path: &str, host: &str, token: Option<&str>) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let auth = token.map(|t| format!("Authorization: Bearer {t}\r\n")).unwrap_or_default();
        write!(s, "GET {path} HTTP/1.1\r\nHost: {host}\r\n{auth}\r\n").unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    #[test]
    fn requires_token_and_local_host() {
        let port = 47899;
        start(port, "secret".into()).unwrap();
        let host = format!("127.0.0.1:{port}");
        assert!(get(port, "/api/health", &host, None).contains("200 OK"));
        assert!(get(port, "/api/tools", &host, None).contains("401"));
        assert!(get(port, "/api/tools", &host, Some("wrong")).contains("401"));
        assert!(get(port, "/api/tools", &host, Some("secret")).contains("list_projects"));
        assert!(get(port, "/api/tools", &format!("evil.example:{port}"), Some("secret")).contains("403"));
        // 16KB 초과 헤더는 431로 거절되고 연결이 종료된다
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let big_val = "A".repeat(MAX_HEADER_BYTES + 256);
        let _ = write!(s, "GET /api/health HTTP/1.1\r\nHost: {host}\r\nX-Big: {big_val}\r\n\r\n");
        let mut resp = String::new();
        let _ = s.read_to_string(&mut resp);
        assert!(resp.contains("431"), "expected 431 for oversize headers, got: {resp}");
        stop();
        assert!(TcpStream::connect(("127.0.0.1", port)).is_err(), "멈추면 포트를 닫아야 합니다");
    }
}
