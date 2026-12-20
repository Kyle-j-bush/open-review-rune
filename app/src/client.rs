//! Finds the local OpenCode server and talks to it over HTTP.
//!
//! OpenCode's background service writes its address and password to a registration file
//! (`$XDG_STATE_HOME/opencode/service.json`, default `~/.local/state/...`). Every call here
//! blocks, so run them off the UI thread.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::time::Duration;

use rune_http::{Client, ClientConfig, Request};

/// Largest response body accepted, so one huge diff can't exhaust memory.
const MAX_BODY: usize = 64 << 20;
pub const LOCATION_CHANGE: &str = "Turn range spans a location change";

/// Where and how to reach a running OpenCode server.
#[derive(Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub url: String,
    /// The `Authorization` header value, when the server has a password.
    auth: Option<String>,
}

impl std::fmt::Debug for Endpoint {
    // Never print the password.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Endpoint").field("url", &self.url).finish_non_exhaustive()
    }
}

/// One event from the server's live stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub kind: String,
    pub session: Option<String>,
}

fn registration_file() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_STATE_HOME").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir).join("opencode").join("service.json"));
    }
    // OpenCode uses Node's homedir(): HOME on Unix, USERPROFILE on Windows.
    std::env::home_dir().map(|home| home.join(".local").join("state").join("opencode").join("service.json"))
}

/// Reads the registration file. Fails when OpenCode isn't running.
pub fn discover() -> Result<Endpoint, String> {
    let path = registration_file().ok_or("No home folder")?;
    let raw = std::fs::read_to_string(path).map_err(|_| "OpenCode is not running".to_owned())?;
    parse_registration(&raw)
}

fn parse_registration(raw: &str) -> Result<Endpoint, String> {
    let doc = rune_json::parse(raw).map_err(|_| "OpenCode service file is unreadable".to_owned())?;
    let root = doc.root();
    let url = root.get("url").and_then(|n| n.as_str()).ok_or("OpenCode service file has no address")?;
    let url = local_origin(url).ok_or("OpenCode service file points off this machine")?;
    let auth = root
        .get("password")
        .and_then(|n| n.as_str())
        .map(|password| format!("Basic {}", base64(format!("opencode:{password}").as_bytes())));
    Ok(Endpoint { url, auth })
}

/// `http://<loopback>:<port>` only, so the password never leaves this machine.
fn local_origin(url: &str) -> Option<String> {
    let rest = url.strip_prefix("http://")?.trim_end_matches('/');
    let (host, port) = rest.rsplit_once(':')?;
    let loopback = matches!(host, "127.0.0.1" | "localhost" | "[::1]");
    (loopback && !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())).then(|| format!("http://{host}:{port}"))
}

impl Endpoint {
    fn request(&self, path: &str) -> Request {
        let request = Request::get(format!("{}{path}", self.url));
        match &self.auth {
            Some(auth) => request.header("Authorization", auth.clone()),
            None => request,
        }
    }

    /// GETs `path` (starting with `/api/`) and returns the body.
    pub fn get(&self, path: &str) -> Result<String, String> {
        let request = self.request(path).timeout(Duration::from_secs(20));
        let response = Client::new().send(&request).map_err(|e| format!("Can't reach OpenCode: {e}"))?;
        match response.status() {
            200 => {}
            400 => {
                if let Ok(body) = response.read_to_end_limited(4096)
                    && let Ok(text) = std::str::from_utf8(&body)
                    && let Ok(doc) = rune_json::parse(text)
                    && doc.root().get("message").and_then(|n| n.as_str()) == Some(LOCATION_CHANGE)
                {
                    return Err(LOCATION_CHANGE.into());
                }
                return Err("OpenCode answered 400".into());
            }
            401 => return Err("OpenCode refused the password".to_owned()),
            status => return Err(format!("OpenCode answered {status}")),
        }
        let body = response.read_to_end_limited(MAX_BODY).map_err(|e| format!("Response cut off: {e}"))?;
        String::from_utf8(body).map_err(|_| "Response isn't text".to_owned())
    }

    /// Streams live events of `kinds` to `on_event` until the connection drops, `on_event` returns
    /// false, or `lifetime` passes (a bound on a server that stalls without closing). Returns why it ended.
    pub fn stream_events(&self, kinds: &[&str], lifetime: Duration, mut on_event: impl FnMut(Event) -> bool) -> String {
        let query: Vec<String> = kinds.iter().map(|k| format!("types={k}")).collect();
        let request = self.request(&format!("/api/event?{}", query.join("&"))).header("Accept", "text/event-stream");
        let client = Client::with_config(ClientConfig::new().timeout(Some(lifetime)));
        let response = match client.send(&request) {
            Ok(r) if r.status() == 200 => r,
            Ok(r) => return format!("OpenCode answered {}", r.status()),
            Err(e) => return format!("Can't reach OpenCode: {e}"),
        };
        for line in BufReader::new(response.into_body()).lines() {
            let Ok(line) = line else { break };
            if let Some(event) = line.strip_prefix("data:").and_then(|data| parse_event(data.trim()))
                && !on_event(event)
            {
                return "Stopped".to_owned();
            }
        }
        "OpenCode closed the connection".to_owned()
    }
}

fn parse_event(data: &str) -> Option<Event> {
    let doc = rune_json::parse(data).ok()?;
    let root = doc.root();
    let kind = root.get("type")?.as_str()?.to_owned();
    let session = root.pointer("/data/sessionID").and_then(|n| n.as_str()).map(str::to_owned);
    Some(Event { kind, session })
}

/// Percent-encodes a query value.
pub fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn base64(input: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= chunk.len() { ABC[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_standard_alphabet() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"opencode:pw"), "b3BlbmNvZGU6cHc=");
    }

    #[test]
    fn reads_the_registration_file() {
        let ep = parse_registration(r#"{"url":"http://127.0.0.1:4096/","pid":1,"password":"pw"}"#).unwrap();
        assert!(parse_registration(r#"{"url":"http://example.com:80","pid":1}"#).is_err(), "off-machine is refused");
        assert!(parse_registration(r#"{"url":"http://u:p@127.0.0.1:1","pid":1}"#).is_err(), "credentials in the URL are refused");
        assert_eq!(ep.url, "http://127.0.0.1:4096");
        assert_eq!(ep.auth.as_deref(), Some("Basic b3BlbmNvZGU6cHc="));
        assert!(!format!("{ep:?}").contains("pw"), "debug output hides the password");
    }

    #[test]
    fn parses_stream_events() {
        let e = parse_event(r#"{"id":"evt_1","type":"session.idle","data":{"sessionID":"ses_1"}}"#).unwrap();
        assert_eq!(e, Event { kind: "session.idle".into(), session: Some("ses_1".into()) });
        assert_eq!(parse_event("not json"), None);
    }

    #[test]
    fn encodes_query_values() {
        assert_eq!(encode("/Users/me/My Repo"), "/Users/me/My%20Repo");
        assert_eq!(encode("a&b=c"), "a%26b%3Dc");
    }
}
