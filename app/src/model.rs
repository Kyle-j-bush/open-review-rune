//! OpenCode's data as the review app sees it, and the blocking calls that load it.

use std::collections::HashMap;

use rune_json::Node;

use crate::client::{Endpoint, encode};

/// A top-level OpenCode session (subagent sessions are left out).
#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    pub id: String,
    pub title: String,
    pub directory: String,
    /// The project's own folder. Differs from `directory` in a worktree, so its chats stay together.
    pub root: String,
    /// Set for sessions in a non-local OpenCode workspace, where local Git changes don't apply.
    pub workspace: Option<String>,
    /// Last activity, in milliseconds since the Unix epoch.
    pub updated: f64,
    /// An agent is working in it right now.
    pub busy: bool,
}

/// One user prompt and the agent work that followed it.
#[derive(Clone, Debug, PartialEq)]
pub struct Turn {
    /// The user message's ID, which the diff API takes as `from`/`to`.
    pub id: String,
    pub created: f64,
    /// The prompt's first non-empty line.
    pub prompt: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Added,
    Modified,
    Deleted,
}

/// One file's change, as the server reports it.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub file: String,
    pub patch: std::sync::Arc<str>,
    pub additions: u32,
    pub deletions: u32,
    pub status: Status,
    /// The server left part of this file out.
    pub truncated: bool,
}

fn str_at<'a>(node: Node<'a>, pointer: &str) -> Option<&'a str> {
    node.pointer(pointer).and_then(|n| n.as_str())
}

fn num_at(node: Node<'_>, pointer: &str) -> Option<f64> {
    node.pointer(pointer).and_then(|n| n.as_f64())
}

fn data_array<'a>(root: Node<'a>) -> Result<rune_json::ArrayIter<'a>, String> {
    root.get("data").and_then(|d| d.iter_array()).ok_or_else(|| "OpenCode sent an unexpected reply".to_owned())
}

/// Both stamps stay set; a session is busy when it went busy after it last went idle.
pub fn is_busy(session: Node<'_>) -> bool {
    num_at(session, "/time/busy").is_some_and(|busy| num_at(session, "/time/idle").is_none_or(|idle| busy > idle))
}

/// Each project's own folder by ID. "global" collects unrelated folders outside Git, so it has none.
fn parse_projects(body: &str) -> HashMap<String, String> {
    let Ok(doc) = rune_json::parse(body) else { return HashMap::new() };
    let root = doc.root();
    // The list comes bare; accept the `data` wrapper other endpoints use too.
    root.iter_array().or_else(|| root.get("data")?.iter_array()).into_iter().flatten()
        .filter_map(|p| Some((str_at(p, "/id")?.to_owned(), str_at(p, "/canonical")?.to_owned())))
        .filter(|(id, _)| id != "global")
        .collect()
}

/// `projects` maps project IDs to their folders; a session in an unknown one stands on its own.
fn parse_session(s: Node<'_>, projects: &HashMap<String, String>) -> Option<Session> {
    if s.get("parentID").is_some_and(|p| !p.is_null()) {
        return None;
    }
    let (id, directory) = (str_at(s, "/id")?, str_at(s, "/location/directory")?);
    Some(Session {
        id: id.to_owned(),
        title: str_at(s, "/title").filter(|t| !t.trim().is_empty()).unwrap_or("Untitled").to_owned(),
        directory: directory.to_owned(),
        root: str_at(s, "/projectID").and_then(|id| projects.get(id)).map_or(directory, String::as_str).to_owned(),
        workspace: str_at(s, "/location/workspaceID").map(str::to_owned),
        updated: num_at(s, "/time/updated").or_else(|| num_at(s, "/time/created")).unwrap_or(0.0),
        busy: is_busy(s),
    })
}

/// One page of the session list.
struct Page {
    sessions: Vec<Session>,
    next: Option<String>,
    /// The server sent no rows at all, not merely none that were kept.
    empty: bool,
}

fn parse_sessions(body: &str, projects: &HashMap<String, String>) -> Result<Page, String> {
    let doc = rune_json::parse(body).map_err(|e| format!("Bad session list: {e}"))?;
    let root = doc.root();
    let mut empty = true;
    let sessions = data_array(root)?.inspect(|_| empty = false).filter_map(|s| parse_session(s, projects)).collect();
    Ok(Page { sessions, next: str_at(root, "/cursor/next").map(str::to_owned), empty })
}

/// Returns this page's turns and the next page's cursor.
pub fn parse_turns(body: &str) -> Result<(Vec<Turn>, Option<String>), String> {
    let doc = rune_json::parse(body).map_err(|e| format!("Bad message list: {e}"))?;
    let root = doc.root();
    let mut out = Vec::new();
    for m in data_array(root)? {
        if str_at(m, "/type") != Some("user") {
            continue;
        }
        let Some(id) = str_at(m, "/id") else { continue };
        let text = str_at(m, "/text").unwrap_or_default();
        let first = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("(no text)");
        out.push(Turn {
            id: id.to_owned(),
            created: num_at(m, "/time/created").unwrap_or(0.0),
            prompt: first.chars().take(200).collect(),
        });
    }
    let next = str_at(root, "/cursor/next").map(str::to_owned);
    Ok((out, next))
}

impl Change {
    pub fn parse(c: Node<'_>) -> Option<Self> {
        let file = str_at(c, "/file").filter(|f| !f.is_empty())?;
        let count = |key: &str| c.get(key).and_then(|n| n.as_u64()).unwrap_or(0).min(u64::from(u32::MAX)) as u32;
        Some(Self {
            file: file.to_owned(),
            patch: str_at(c, "/patch").unwrap_or_default().into(),
            additions: count("additions"),
            deletions: count("deletions"),
            status: match str_at(c, "/status") {
                Some("added") => Status::Added,
                Some("deleted") => Status::Deleted,
                _ => Status::Modified,
            },
            truncated: c.get("more").and_then(|m| m.as_bool()).unwrap_or(false),
        })
    }
}

pub fn parse_changes(body: &str) -> Result<Vec<Change>, String> {
    let doc = rune_json::parse(body).map_err(|e| format!("Bad diff: {e}"))?;
    let mut out: Vec<_> = data_array(doc.root())?.filter_map(Change::parse).collect();
    out.sort_by(|a, b| a.file.cmp(&b.file));
    Ok(out)
}

/// A session list, as far as it could be loaded.
#[derive(Debug)]
pub struct Listed {
    pub sessions: Vec<Session>,
    /// Why the list may be missing sessions.
    pub error: Option<String>,
    /// The kept session, when the server says it no longer exists.
    pub gone: Option<String>,
}

/// A backstop against a server that hands out new cursors forever: 200,000 sessions.
const MAX_PAGES: usize = 1000;

/// Every top-level session, newest first. `keep` (the one on screen) is asked for by ID when the
/// pages miss it, so only a session the server no longer has drops out. Fails only when nothing
/// could be listed; a later failure keeps what loaded and says why in [`Listed::error`].
pub fn load_sessions(ep: &Endpoint, keep: Option<&str>) -> Result<Listed, String> {
    let projects = ep.get("/api/project").map(|body| parse_projects(&body)).unwrap_or_default();
    let base = "/api/session?limit=200";
    let (mut sessions, mut error, mut gone) = (Vec::new(), None, None);
    let mut cursors = std::collections::HashSet::new();
    // Without `parentID=null`, subagents fill the pages. The cursor keeps both filters.
    let mut path = format!("{base}&order=desc&parentID=null");
    loop {
        let page = match ep.get(&path).and_then(|body| parse_sessions(&body, &projects)) {
            Ok(page) => page,
            Err(e) if cursors.is_empty() => return Err(e),
            Err(e) => {
                error = Some(e);
                break;
            }
        };
        sessions.extend(page.sessions);
        let Some(cursor) = page.next else { break };
        let next = format!("{base}&cursor={}", encode(&cursor));
        // An empty page pointing at itself is the end.
        if page.empty && next == path {
            break;
        }
        path = next;
        if !cursors.insert(cursor) || cursors.len() >= MAX_PAGES {
            error = Some("OpenCode's session list never ended".to_owned());
            break;
        }
    }
    // Activity between two requests can list a session on both pages.
    let mut seen = std::collections::HashSet::new();
    sessions.retain(|s: &Session| seen.insert(s.id.clone()));
    if let Some(id) = keep.filter(|id| !seen.contains(*id)) {
        match ep.get(&format!("/api/session/{}", encode(id))).and_then(|body| parse_one(&body, id, &projects)) {
            Ok(session) => sessions.push(session),
            Err(e) if e == crate::client::NOT_FOUND => gone = Some(id.to_owned()),
            Err(e) => error = Some(e),
        }
    }
    Ok(Listed { sessions, error, gone })
}

/// The reply to asking for session `id`; anything but that session is an error.
fn parse_one(body: &str, id: &str, projects: &HashMap<String, String>) -> Result<Session, String> {
    let doc = rune_json::parse(body).map_err(|e| format!("Bad session: {e}"))?;
    doc.root().get("data").and_then(|s| parse_session(s, projects)).filter(|s| s.id == id)
        .ok_or_else(|| "OpenCode sent an unexpected reply".to_owned())
}

/// Every turn of `session`, oldest first, in the server's order.
pub fn load_turns(ep: &Endpoint, session: &str) -> Result<Vec<Turn>, String> {
    let base = format!("/api/session/{}/message?type=user&limit=200", encode(session));
    let mut turns = Vec::new();
    let mut path = format!("{base}&order=asc");
    // A cap keeps a server that keeps handing out cursors from looping forever.
    for _ in 0..50 {
        let (page, next) = parse_turns(&ep.get(&path)?)?;
        let done = page.is_empty();
        turns.extend(page);
        match next {
            Some(cursor) if !done => path = format!("{base}&cursor={}", encode(&cursor)),
            _ => break,
        }
    }
    let mut seen = std::collections::HashSet::new();
    turns.retain(|t| seen.insert(t.id.clone()));
    Ok(turns)
}

/// What the agent changed from turn `from` through turn `to` (user message IDs).
pub fn load_turn_diff(ep: &Endpoint, session: &str, from: &str, to: &str) -> Result<Vec<Change>, String> {
    let mut path = format!("/api/session/{}/diff?from={}", encode(session), encode(from));
    if to != from {
        path.push_str(&format!("&to={}", encode(to)));
    }
    match ep.get(&path) {
        Err(e) if e == crate::client::LOCATION_CHANGE => Ok(Vec::new()),
        result => parse_changes(&result?),
    }
}

/// The folder's uncommitted Git changes, including new files.
pub fn load_working_diff(ep: &Endpoint, directory: &str) -> Result<Vec<Change>, String> {
    let path = format!("/api/vcs/diff?location%5Bdirectory%5D={}&mode=working&untracked=files", encode(directory));
    parse_changes(&ep.get(&path)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_skip_subagents_and_read_busy() {
        let body = r#"{"data":[
            {"id":"ses_a","title":"Fix login","location":{"directory":"/r"},"time":{"created":1,"updated":5,"busy":4}},
            {"id":"ses_b","parentID":"ses_a","title":"child","location":{"directory":"/r"},"time":{"created":2}},
            {"id":"ses_c","title":"  ","location":{"directory":"/s"},"time":{"created":3}},
            {"id":"ses_d","title":"Done","location":{"directory":"/s"},"time":{"created":3,"busy":6,"idle":9}}
        ]}"#;
        let s = parse_sessions(body, &HashMap::new()).unwrap().sessions;
        assert_eq!(s.len(), 3);
        assert!(!s[2].busy, "went idle after it went busy");
        assert!(s[0].busy && s[0].updated == 5.0);
        assert!(!s[1].busy && s[1].title == "Untitled" && s[1].updated == 3.0);
    }

    #[test]
    fn worktree_sessions_belong_to_their_project() {
        let projects = parse_projects(r#"[{"id":"p","canonical":"/r"},{"id":"global","canonical":"/"}]"#);
        let s = parse_sessions(r#"{"data":[
            {"id":"ses_a","projectID":"p","location":{"directory":"/r"}},
            {"id":"ses_b","projectID":"p","location":{"directory":"/elsewhere/feature"}},
            {"id":"ses_c","projectID":"global","location":{"directory":"/notes"}},
            {"id":"ses_d","projectID":"new","location":{"directory":"/new"}}
        ]}"#, &projects).unwrap().sessions;
        assert_eq!(s.iter().map(|s| s.root.as_str()).collect::<Vec<_>>(), ["/r", "/r", "/notes", "/new"]);
        assert_eq!(s[1].directory, "/elsewhere/feature");
    }

    /// A server that answers each request in turn with `replies`, returning the paths it was asked.
    fn serve(replies: Vec<(u16, String)>) -> (Endpoint, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{BufRead, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        // A request that never comes fails the test instead of hanging it.
        listener.set_nonblocking(true).unwrap();
        let ep = Endpoint::local(format!("http://{}", listener.local_addr().unwrap()));
        let server = std::thread::spawn(move || {
            replies.into_iter().map(|(status, body)| {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(e) => assert!(std::time::Instant::now() < deadline, "no request came: {e}"),
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                };
                stream.set_nonblocking(false).unwrap();
                let mut lines = std::io::BufReader::new(stream.try_clone().unwrap()).lines().map(Result::unwrap);
                let request = lines.next().unwrap();
                lines.find(String::is_empty);
                write!(stream, "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                request.split(' ').nth(1).unwrap().to_owned()
            }).collect()
        });
        (ep, server)
    }

    fn listed(id: &str) -> String {
        format!(r#"{{"id":"{id}","location":{{"directory":"/r"}}}}"#)
    }

    fn page(ids: &[&str], next: &str) -> (u16, String) {
        let data: Vec<_> = ids.iter().map(|id| listed(id)).collect();
        (200, format!(r#"{{"data":[{}],"cursor":{{{next}}}}}"#, data.join(",")))
    }

    fn ids(listed: &Listed) -> Vec<&str> {
        listed.sessions.iter().map(|s| s.id.as_str()).collect()
    }

    fn one(id: &str) -> (u16, String) {
        (200, format!(r#"{{"data":{}}}"#, listed(id)))
    }

    #[test]
    fn sessions_are_paged_and_the_kept_one_is_asked_for() {
        let child = r#"{"data":[{"id":"ses_child","parentID":"ses_1"}],"cursor":{"next":"c3"}}"#;
        let (ep, server) = serve(vec![
            (200, "[]".into()),
            page(&["ses_1", "ses_2"], r#""next":"c 2""#),
            (200, child.into()),
            page(&[], r#""next":"c4""#),
            page(&["ses_2", "ses_3"], r#""next":"c5""#),
            page(&[], r#""next":"c5""#),
            one("ses_old"),
        ]);
        let list = load_sessions(&ep, Some("ses_old")).unwrap();
        assert_eq!(ids(&list), ["ses_1", "ses_2", "ses_3", "ses_old"]);
        assert_eq!((list.error, list.gone), (None, None));
        let asked = server.join().unwrap();
        let cursors: Vec<_> = asked[2..6].iter().map(|path| path.rsplit('=').next().unwrap()).collect();
        assert_eq!(cursors, ["c%202", "c3", "c4", "c5"]);
        assert_eq!(asked[6], "/api/session/ses_old");
    }

    #[test]
    fn a_list_that_stops_early_says_so_and_keeps_what_loaded() {
        for last in [(500, "{}".to_owned()), page(&["ses_2"], r#""next":"c2""#)] {
            let (ep, server) = serve(vec![(200, "[]".into()), page(&["ses_1"], r#""next":"c2""#), last]);
            let list = load_sessions(&ep, None).unwrap();
            assert!(ids(&list)[0] == "ses_1" && list.error.is_some(), "{list:?}");
            server.join().unwrap();
        }
        let (ep, server) = serve(vec![(200, "[]".into()), (500, "{}".into())]);
        assert!(load_sessions(&ep, None).is_err(), "nothing listed at all");
        server.join().unwrap();
    }

    #[test]
    fn only_a_session_the_server_lost_is_gone() {
        let lookups = [(404, "{}".to_owned()), (500, "{}".into()), (200, r#"{"data":null}"#.into()),
            (200, r#"{"data":{"id":"ses_old"}}"#.into()), one("ses_other")];
        for (i, reply) in lookups.into_iter().enumerate() {
            let (ep, server) = serve(vec![(200, "[]".into()), page(&["ses_1"], ""), reply]);
            let list = load_sessions(&ep, Some("ses_old")).unwrap();
            assert_eq!(ids(&list), ["ses_1"]);
            assert_eq!(list.gone.as_deref(), (i == 0).then_some("ses_old"));
            assert_eq!(list.error.is_none(), i == 0, "not knowing is reported: {list:?}");
            assert_eq!(server.join().unwrap()[2], "/api/session/ses_old");
        }
    }

    #[test]
    fn turns_keep_the_first_line_and_the_cursor() {
        let body = r#"{"cursor":{"next":"c2"},"data":[
            {"id":"msg_1","type":"user","time":{"created":10},"text":"\n  Add retries  \nmore"},
            {"id":"msg_2","type":"assistant","time":{"created":11}}
        ]}"#;
        let (t, next) = parse_turns(body).unwrap();
        assert_eq!(t, vec![Turn { id: "msg_1".into(), created: 10.0, prompt: "Add retries".into() }]);
        assert_eq!(next.as_deref(), Some("c2"));
    }

    #[test]
    fn changes_are_sorted_and_flag_truncation() {
        let body = r#"{"data":[
            {"file":"b.rs","patch":"p","additions":2,"deletions":1,"status":"modified"},
            {"file":"a.rs","patch":"q","additions":3,"deletions":0,"status":"added","more":true}
        ]}"#;
        let c = parse_changes(body).unwrap();
        assert_eq!(c[0].file, "a.rs");
        assert!(c[0].truncated && c[0].status == Status::Added);
        assert!(!c[1].truncated && c[1].status == Status::Modified);
    }

    #[test]
    fn rejects_replies_without_data() {
        assert!(parse_changes(r#"{"error":"nope"}"#).is_err());
    }
}
