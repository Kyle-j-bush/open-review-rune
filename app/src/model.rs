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
pub fn parse_sessions(body: &str, projects: &HashMap<String, String>) -> Result<Vec<Session>, String> {
    let doc = rune_json::parse(body).map_err(|e| format!("Bad session list: {e}"))?;
    let mut out = Vec::new();
    for s in data_array(doc.root())? {
        let is_child = s.get("parentID").is_some_and(|p| !p.is_null());
        let (Some(id), Some(directory)) = (str_at(s, "/id"), str_at(s, "/location/directory")) else { continue };
        if is_child {
            continue;
        }
        out.push(Session {
            id: id.to_owned(),
            title: str_at(s, "/title").filter(|t| !t.trim().is_empty()).unwrap_or("Untitled").to_owned(),
            directory: directory.to_owned(),
            root: str_at(s, "/projectID").and_then(|id| projects.get(id)).map_or(directory, String::as_str).to_owned(),
            workspace: str_at(s, "/location/workspaceID").map(str::to_owned),
            updated: num_at(s, "/time/updated").or_else(|| num_at(s, "/time/created")).unwrap_or(0.0),
            busy: is_busy(s),
        });
    }
    Ok(out)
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

/// The newest top-level sessions, newest first.
pub fn load_sessions(ep: &Endpoint) -> Result<Vec<Session>, String> {
    // Without `parentID=null`, subagents fill the limit and push chats off the end.
    let sessions = ep.get("/api/session?limit=200&order=desc&parentID=null")?;
    let projects = ep.get("/api/project").map(|body| parse_projects(&body)).unwrap_or_default();
    parse_sessions(&sessions, &projects)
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
        let s = parse_sessions(body, &HashMap::new()).unwrap();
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
        ]}"#, &projects).unwrap();
        assert_eq!(s.iter().map(|s| s.root.as_str()).collect::<Vec<_>>(), ["/r", "/r", "/notes", "/new"]);
        assert_eq!(s[1].directory, "/elsewhere/feature");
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
