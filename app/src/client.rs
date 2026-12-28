//! Finds the local OpenCode server and talks to it over HTTP.
//!
//! OpenCode's background service writes its address and password to a registration file
//! (`$XDG_STATE_HOME/opencode/service.json`, default `~/.local/state/...`). Every call here
//! blocks, so run them off the UI thread.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::time::Duration;

use rune_http::{Client, ClientConfig, ProxyConfig, Request};

/// Largest response body accepted, so one huge diff can't exhaust memory.
const MAX_BODY: usize = 64 << 20;
/// Largest live event accepted; bigger ones are skipped, not buffered.
const MAX_EVENT: usize = 1 << 20;
pub const LOCATION_CHANGE: &str = "Turn range spans a location change";
pub const NOT_FOUND: &str = "OpenCode answered 404";

/// Where and how to reach a running OpenCode server.
#[derive(Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub url: String,
    /// The `Authorization` header value, when the server has a password.
    auth: Option<String>,
    pid: Option<u32>,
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
    pub tool: Option<Box<ToolEvent>>,
}

/// A tool call starting, ending or moving to the background.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolEvent {
    pub id: String,
    /// The session's folder.
    pub root: PathBuf,
    pub command: String,
    pub workdir: String,
    /// It moved to the background, so this isn't its end.
    pub background: bool,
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
    let pid = root.get("pid").and_then(|n| n.as_u64()).and_then(|n| u32::try_from(n).ok())
        .filter(|&p| p > 0 && p <= i32::MAX as u32);
    if auth.is_some() && pid.is_none() {
        return Err("OpenCode service file has no valid process ID".into());
    }
    Ok(Endpoint { url, auth, pid })
}

#[cfg(unix)]
fn running(pid: u32) -> bool {
    std::process::Command::new("/bin/kill").arg("-0").arg(pid.to_string())
        .output().is_ok_and(|out| out.status.success())
}

#[cfg(windows)]
fn running(pid: u32) -> bool {
    use std::os::windows::process::CommandExt;
    let Some(root) = std::env::var_os("SystemRoot") else { return false };
    std::process::Command::new(PathBuf::from(root).join("System32/tasklist.exe"))
        .creation_flags(0x0800_0000).args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .output().is_ok_and(|out| out.status.success() && String::from_utf8_lossy(&out.stdout).starts_with('"'))
}

/// `http://<loopback>:<port>` only, so the password never leaves this machine.
fn local_origin(url: &str) -> Option<String> {
    let rest = url.strip_prefix("http://")?.trim_end_matches('/');
    let (host, port) = rest.rsplit_once(':')?;
    let loopback = matches!(host, "127.0.0.1" | "localhost" | "[::1]");
    (loopback && !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())).then(|| format!("http://{host}:{port}"))
}

/// A client that always connects straight to the loopback server. Proxy variables
/// (`HTTP_PROXY`, `ALL_PROXY`) are ignored: a proxy would receive the OpenCode password and
/// every diff, and most can't reach the user's loopback anyway.
fn client(config: ClientConfig) -> Client {
    Client::with_config(config.proxy(ProxyConfig::None))
}

impl Endpoint {
    /// A server without a password at `url` (tests).
    #[cfg(test)]
    pub fn local(url: String) -> Endpoint {
        Endpoint { url, auth: None, pid: None }
    }

    fn request(&self, path: &str) -> Result<Request, String> {
        // Cached endpoints outlive discovery, including after a server crash.
        if self.pid.is_some_and(|pid| !running(pid)) {
            return Err("OpenCode is not running".into());
        }
        let request = Request::get(format!("{}{path}", self.url));
        Ok(match &self.auth {
            Some(auth) => request.header("Authorization", auth.clone()),
            None => request,
        })
    }

    /// GETs `path` (starting with `/api/`) and returns the body.
    pub fn get(&self, path: &str) -> Result<String, String> {
        let request = self.request(path)?.timeout(Duration::from_secs(20));
        let response = client(ClientConfig::new()).send(&request).map_err(|e| format!("Can't reach OpenCode: {e}"))?;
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
            404 => return Err(NOT_FOUND.into()),
            status => return Err(format!("OpenCode answered {status}")),
        }
        let body = response.read_to_end_limited(MAX_BODY).map_err(|e| format!("Response cut off: {e}"))?;
        String::from_utf8(body).map_err(|_| "Response isn't text".to_owned())
    }

    /// Streams live events of `kinds` to `on_event` until the connection drops, `on_event` returns
    /// false, or `lifetime` passes (a bound on a server that stalls without closing). Returns why it ended.
    pub fn stream_events(&self, kinds: &[&str], lifetime: Duration, mut on_event: impl FnMut(Event) -> bool) -> String {
        let query: Vec<String> = kinds.iter().map(|k| format!("types={k}")).collect();
        let request = match self.request(&format!("/api/event?{}", query.join("&"))) {
            Ok(request) => request,
            Err(why) => return why,
        }.header("Accept", "text/event-stream");
        let response = match client(ClientConfig::new().timeout(Some(lifetime))).send(&request) {
            Ok(r) if r.status() == 200 => r,
            Ok(r) => return format!("OpenCode answered {}", r.status()),
            Err(e) => return format!("Can't reach OpenCode: {e}"),
        };
        let mut reader = BufReader::new(response.into_body());
        let mut events = Events::default();
        let mut line = Vec::new();
        while let Ok(true) = read_line(&mut reader, &mut line, MAX_EVENT) {
            if let Some(event) = events.feed(&line)
                && !on_event(event)
            {
                return "Stopped".to_owned();
            }
        }
        "OpenCode closed the connection".to_owned()
    }
}

/// Reads one line (without its `\n` or `\r\n`) into `line`. A line longer than `max` is
/// skipped to its end and comes back empty, so one oversized event can't exhaust memory.
/// Returns false at the end of the stream.
fn read_line(reader: &mut impl BufRead, line: &mut Vec<u8>, max: usize) -> std::io::Result<bool> {
    line.clear();
    let mut too_long = false;
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            return Ok(!line.is_empty() || too_long);
        }
        let newline = buf.iter().position(|&b| b == b'\n');
        let (chunk, done) = match newline {
            Some(i) => (&buf[..i], i + 1),
            None => (buf, buf.len()),
        };
        if !too_long && line.len() + chunk.len() <= max {
            line.extend_from_slice(chunk);
        } else {
            too_long = true;
            line.clear();
        }
        reader.consume(done);
        if newline.is_some() {
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return Ok(true);
        }
    }
}

/// Collects an event's `data:` lines until the blank line that ends it, as the
/// Server-Sent Events format allows one event to span several `data:` lines.
#[derive(Default)]
struct Events {
    data: String,
}

impl Events {
    fn feed(&mut self, line: &[u8]) -> Option<Event> {
        if line.is_empty() {
            let event = parse_event(self.data.trim());
            self.data.clear();
            return event;
        }
        let line = String::from_utf8_lossy(line);
        if let Some(value) = line.strip_prefix("data:") {
            if !self.data.is_empty() {
                self.data.push('\n');
            }
            // One optional space follows the colon.
            self.data.push_str(value.strip_prefix(' ').unwrap_or(value));
            if self.data.len() > MAX_EVENT {
                self.data.clear();
            }
        }
        None
    }
}

fn parse_event(data: &str) -> Option<Event> {
    let doc = rune_json::parse(data).ok()?;
    let root = doc.root();
    let kind = root.get("type")?.as_str()?.to_owned();
    let session = root.pointer("/data/sessionID").and_then(|n| n.as_str()).map(str::to_owned);
    let text = |pointer: &str| root.pointer(pointer).and_then(|n| n.as_str()).unwrap_or_default().to_owned();
    let tool = kind.starts_with("session.tool.").then(|| Box::new(ToolEvent {
        id: text("/data/id"),
        root: text("/location/directory").into(),
        command: text(if root.pointer("/data/input/code").is_some() { "/data/input/code" } else { "/data/input/command" }),
        workdir: text("/data/input/workdir"),
        background: text("/data/metadata/status") == "running" || root.pointer("/data/metadata/jobID").is_some(),
    }));
    Some(Event { kind, session, tool })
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
    fn stale_registration_cannot_authorize_requests() {
        for pid in ["null", "0", "-1", "4294967296"] {
            assert!(parse_registration(&format!(r#"{{"url":"http://localhost:1","password":"pw","pid":{pid}}}"#)).is_err());
        }
        let mut ep = parse_registration(r#"{"url":"http://localhost:1","password":"pw","pid":2147483647}"#).unwrap();
        assert!(ep.request("/api/event").is_err());
        ep.pid = Some(std::process::id());
        assert!(ep.request("/api/event").is_ok());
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
        assert_eq!(e, Event { kind: "session.idle".into(), session: Some("ses_1".into()), tool: None });
        let e = parse_event(r#"{"type":"session.tool.called","location":{"directory":"/r"},"data":{"sessionID":"ses_1","id":"call_1","input":{"command":"ls","workdir":"../wt"}}}"#).unwrap();
        assert_eq!(e.tool.as_deref(), Some(&ToolEvent { id: "call_1".into(), root: "/r".into(), command: "ls".into(), workdir: "../wt".into(), ..ToolEvent::default() }));
        let e = parse_event(r#"{"type":"session.tool.success","data":{"id":"call_1","metadata":{"status":"running"}}}"#).unwrap();
        assert!(e.tool.unwrap().background);
        assert_eq!(parse_event("not json"), None);
    }

    #[test]
    fn stream_events_span_lines_and_end_at_a_blank_line() {
        let raw = "event: x\r\ndata: {\"type\":\"session.idle\",\ndata: \"data\":{\"sessionID\":\"ses_1\"}}\r\n\r\n: ping\n\ndata: nope\n\ndata:{\"type\":\"session.created\"}\n\n";
        let mut reader = std::io::BufReader::with_capacity(7, raw.as_bytes());
        let (mut events, mut line, mut out) = (Events::default(), Vec::new(), Vec::new());
        while read_line(&mut reader, &mut line, MAX_EVENT).unwrap() {
            out.extend(events.feed(&line));
        }
        assert_eq!(out, vec![
            Event { kind: "session.idle".into(), session: Some("ses_1".into()), tool: None },
            Event { kind: "session.created".into(), session: None, tool: None },
        ]);
    }

    #[test]
    fn oversized_lines_are_skipped_not_buffered() {
        let mut reader = std::io::BufReader::with_capacity(4, "0123456789\nok\nlast".as_bytes());
        let mut line = Vec::new();
        let mut lines = Vec::new();
        while read_line(&mut reader, &mut line, 5).unwrap() {
            lines.push(String::from_utf8(line.clone()).unwrap());
        }
        assert_eq!(lines, ["", "ok", "last"]);
    }

    #[test]
    fn encodes_query_values() {
        assert_eq!(encode("/Users/me/My Repo"), "/Users/me/My%20Repo");
        assert_eq!(encode("a&b=c"), "a%26b%3Dc");
    }
}
