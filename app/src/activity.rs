//! What the agent did in a turn: its prompt and tool calls in order, for the activity timeline.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use rune_json::Node;

use crate::client::{Endpoint, encode};
use crate::model::Change;

/// Keep the end of command logs and the beginning of other tool results.
const PREVIEW_BYTES: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Prompt,
    Read,
    Search,
    Edit,
    Run,
    Agent,
    Web,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Running,
    Done,
    Failed,
}

/// One recorded result. Consecutive reads and searches share a timeline row.
#[derive(Clone, Debug, PartialEq)]
pub struct ResultPreview {
    pub input: String,
    pub range: String,
    pub text: String,
}

/// One row of the timeline: a prompt, a tool call, or a run of reads merged into one.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub kind: Kind,
    /// `Read 4 files`, `Edited backoff.rs`, `cargo test retry`.
    pub title: String,
    /// The folders involved, or why it failed.
    pub detail: String,
    pub status: Status,
    pub start: f64,
    pub end: Option<f64>,
    /// Paths it read or changed, relative to the session folder when inside it.
    pub files: Vec<String>,
    /// Only completed edits with a recorded diff, including those delegated to a child.
    pub patches: Vec<Change>,
    pub child: Option<String>,
    /// Original shell input, including directory changes and multi-line scripts.
    pub command: String,
    pub previews: Vec<ResultPreview>,
    /// A command's output (its end, when long).
    pub output: String,
    pub exit: Option<i64>,
}

/// A turn (or range of turns) as a timeline.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Activity {
    pub steps: Vec<Step>,
    pub agent: String,
    pub model: String,
    pub start: f64,
    /// When the agent stopped, or `None` while it still works.
    pub end: Option<f64>,
    /// Why the turn ended in failure (quota, provider error).
    pub error: Option<String>,
    /// `Thinking` or `Writing` while the agent is between tool calls.
    pub between: Option<&'static str>,
    /// The latest nonempty assistant message in the selection.
    pub said: String,
}

/// The turn's state as the header shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Running,
    Failed,
    Done,
}

impl Activity {
    pub fn phase(&self, busy: bool) -> Phase {
        if self.end.is_none() && busy {
            return Phase::Running;
        }
        let last_run_failed = self.steps.iter().rev().find(|s| s.kind == Kind::Run).is_some_and(|s| s.status == Status::Failed);
        if self.error.is_some() || last_run_failed { Phase::Failed } else { Phase::Done }
    }

    /// The step the header names: the running one, else the latest that isn't the prompt.
    pub fn current(&self) -> Option<&Step> {
        self.steps.iter().rev().find(|s| s.status == Status::Running).or_else(|| self.steps.iter().rev().find(|s| s.kind != Kind::Prompt))
    }

    /// The latest command, for the output shortcut and turn status.
    pub fn last_run(&self) -> Option<usize> {
        self.steps.iter().rposition(|s| s.kind == Kind::Run)
    }
}

// ---------- the wire ----------

/// A message, cut down to what the timeline needs.
#[derive(Clone, Debug, PartialEq)]
enum Msg {
    User { id: String, time: f64, text: String },
    Assistant { time: f64, done: bool, agent: String, model: String, parts: Vec<Part> },
    Idle { time: f64, error: Option<String> },
    Other { id: String },
}

impl Msg {
    fn id(&self) -> Option<&str> {
        match self {
            Msg::User { id, .. } | Msg::Other { id } => Some(id),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Part {
    Tool(Box<Tool>),
    Text(String),
    Thinking,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Tool {
    name: String,
    status: String,
    path: String,
    command: String,
    pattern: String,
    description: String,
    files: Vec<String>,
    patches: Vec<Change>,
    child: Option<String>,
    exit: Option<i64>,
    output: String,
    start: f64,
    end: Option<f64>,
}

fn s<'a>(node: Node<'a>, pointer: &str) -> &'a str {
    node.pointer(pointer).and_then(|n| n.as_str()).unwrap_or_default()
}

fn num(node: Node<'_>, pointer: &str) -> Option<f64> {
    node.pointer(pointer).and_then(|n| n.as_f64())
}

fn tail(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut at = text.len() - max;
    while !text.is_char_boundary(at) {
        at += 1;
    }
    text[at..].to_owned()
}

fn parse_tool(p: Node<'_>) -> Tool {
    let state = p.get("state");
    let input = |key: &str| state.and_then(|st| st.pointer(&format!("/input/{key}"))).and_then(|n| n.as_str()).unwrap_or_default().to_owned();
    let mut patches: Vec<_> = p.pointer("/state/metadata/files").and_then(|n| n.iter_array())
        .into_iter().flatten().filter_map(Change::parse).collect();
    let mut files: Vec<_> = patches.iter().map(|c| c.file.clone()).collect();
    // Input and metadata usually name the same files, sometimes with different roots.
    if files.is_empty() {
        for line in input("patchText").lines() {
            for prefix in ["*** Update File: ", "*** Add File: ", "*** Delete File: "] {
                if let Some(path) = line.strip_prefix(prefix) {
                    files.push(path.trim().to_owned());
                }
            }
        }
    }
    patches.retain(|c| !c.patch.trim().is_empty());
    let mut output = String::new();
    if let Some(content) = state.and_then(|st| st.get("content")).and_then(|n| n.iter_array()) {
        for c in content {
            output.push_str(s(c, "/text"));
        }
    }
    if output.is_empty() {
        output.push_str(s(p, "/state/output"));
    }
    if output.is_empty() {
        output.push_str(s(p, "/state/error"));
    }
    let name = s(p, "/name");
    if matches!(name, "shell" | "bash") {
        output = tail(&output, PREVIEW_BYTES);
    } else {
        limit_preview(&mut output);
    }
    Tool {
        name: name.to_owned(),
        status: state.map(|st| s(st, "/status")).unwrap_or_default().to_owned(),
        path: [input("path"), input("filePath")].into_iter().find(|v| !v.is_empty()).unwrap_or_default(),
        command: input("command"),
        pattern: [input("pattern"), input("query"), input("url")].into_iter().find(|v| !v.is_empty()).unwrap_or_default(),
        description: match name {
            "question" => s(p, "/state/input/questions/0/question").to_owned(),
            "read" => {
                let first = num(p, "/state/input/offset").unwrap_or(1.0).max(1.0) as u64;
                match num(p, "/state/input/limit").map(|n| n as u64) {
                    Some(n) if n > 0 => format!("Requested lines {first}–{}", first.saturating_add(n - 1)),
                    _ if first > 1 => format!("From line {first}"),
                    _ => String::new(),
                }
            }
            _ => input("description"),
        },
        files,
        patches,
        child: p.pointer("/state/metadata/sessionID").and_then(|v| v.as_str()).map(str::to_owned),
        exit: state.and_then(|st| st.pointer("/metadata/exit")).and_then(|n| n.as_i64()),
        output,
        start: num(p, "/time/created").unwrap_or(0.0),
        end: num(p, "/time/completed"),
    }
}

fn parse_msg(m: Node<'_>) -> Msg {
    let time = num(m, "/time/created").unwrap_or(0.0);
    match s(m, "/type") {
        "user" => Msg::User { id: s(m, "/id").to_owned(), time, text: s(m, "/text").to_owned() },
        "assistant" => {
            let mut parts = Vec::new();
            if let Some(content) = m.get("content").and_then(|c| c.iter_array()) {
                for p in content {
                    match s(p, "/type") {
                        "tool" => parts.push(Part::Tool(Box::new(parse_tool(p)))),
                        "text" => parts.push(Part::Text(s(p, "/text").to_owned())),
                        "reasoning" => parts.push(Part::Thinking),
                        _ => {}
                    }
                }
            }
            Msg::Assistant {
                time,
                done: num(m, "/time/completed").is_some(),
                agent: s(m, "/agent").to_owned(),
                model: s(m, "/model/id").to_owned(),
                parts,
            }
        }
        "idle" => {
            let failed = s(m, "/outcome") == "failed";
            let why = s(m, "/error/message").lines().next().unwrap_or_default();
            Msg::Idle { time, error: failed.then(|| if why.is_empty() { "The agent stopped with an error".to_owned() } else { why.to_owned() }) }
        }
        _ => Msg::Other { id: s(m, "/id").to_owned() },
    }
}

/// One page of messages, in the server's order, and the next page's cursor.
fn parse_page(body: &str) -> Result<(Vec<Msg>, Option<String>), String> {
    let doc = rune_json::parse(body).map_err(|e| format!("Bad message list: {e}"))?;
    let root = doc.root();
    let data = root.get("data").and_then(|d| d.iter_array()).ok_or("OpenCode sent an unexpected reply")?;
    let msgs = data.map(parse_msg).collect();
    Ok((msgs, root.pointer("/cursor/next").and_then(|n| n.as_str()).map(str::to_owned)))
}

// ---------- building the timeline ----------

/// `("src/net/", "retry.rs")`.
fn split(path: &str) -> (&str, &str) {
    match path.rfind(['/', '\\']) {
        Some(i) => (&path[..=i], &path[i + 1..]),
        None => ("", path),
    }
}

fn relative(path: &str, root: &str) -> String {
    let root = root.trim_end_matches(['/', '\\']);
    match path.strip_prefix(root).and_then(|p| p.strip_prefix(['/', '\\'])) {
        Some(rest) if !root.is_empty() => rest.to_owned(),
        _ => path.to_owned(),
    }
}

/// `src/net/ · tests/`, at most three folders.
fn folders(files: &[String]) -> String {
    let mut dirs: Vec<&str> = Vec::new();
    for f in files {
        let dir = split(f).0;
        let dir = if dir.is_empty() { "./" } else { dir };
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    let more = dirs.len().saturating_sub(3);
    let mut out = dirs.into_iter().take(3).collect::<Vec<_>>().join("  ·  ");
    if more > 0 {
        out.push_str(&format!("  ·  +{more}"));
    }
    out
}

/// A command as people say it: the first line, without a leading `cd somewhere &&`.
fn command_title(command: &str) -> String {
    let line = command.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("Command");
    let line = match line.strip_prefix("cd ") {
        Some(rest) => rest.split_once("&&").or_else(|| rest.split_once(';')).map_or(line, |(_, after)| after.trim()),
        None => line,
    };
    line.chars().take(120).collect()
}

fn step_from(tool: &Tool, root: &str) -> Step {
    let failed = tool.status == "error" || tool.exit.is_some_and(|e| e != 0);
    let status = match tool.status.as_str() {
        "running" | "pending" => Status::Running,
        _ if failed => Status::Failed,
        _ => Status::Done,
    };
    let path = relative(&tool.path, root);
    let mut files = Vec::new();
    for file in &tool.files {
        let file = relative(file, root);
        if !files.contains(&file) {
            files.push(file);
        }
    }
    if files.is_empty() && !path.is_empty() {
        files.push(path.clone());
    }
    let named = |verb: &str| match files.as_slice() {
        [one] => format!("{verb} {}", split(one).1),
        [] => verb.to_owned(),
        many => format!("{verb} {} files", many.len()),
    };
    let (kind, title, detail) = match tool.name.as_str() {
        "read" => (Kind::Read, named("Read"), folders(&files)),
        "grep" | "glob" | "search" | "list" | "ls" => {
            let what = if tool.pattern.is_empty() { "Searched".to_owned() } else { format!("Searched “{}”", tool.pattern) };
            (Kind::Search, what, folders(&files))
        }
        "edit" | "write" | "patch" | "apply_patch" | "multiedit" => (Kind::Edit, named("Edited"), folders(&files)),
        "shell" | "bash" => (Kind::Run, command_title(&tool.command), String::new()),
        "subagent" | "task" => (Kind::Agent, if tool.description.is_empty() { "Subagent".to_owned() } else { tool.description.clone() }, String::new()),
        "webfetch" | "websearch" | "web_search" | "fetch" => (Kind::Web, if tool.pattern.is_empty() { "Searched the web".to_owned() } else { tool.pattern.clone() }, String::new()),
        "question" => (Kind::Other, "Asked you".to_owned(), String::new()),
        other => (Kind::Other, other.to_owned(), String::new()),
    };
    let detail = match (status, tool.exit) {
        (Status::Failed, Some(code)) => format!("exit {code}"),
        (Status::Failed, None) if kind == Kind::Run => "failed".to_owned(),
        _ => detail,
    };
    let output = if kind == Kind::Run { tool.output.clone() } else { String::new() };
    let mut patches = Vec::new();
    if kind == Kind::Edit && tool.status == "completed" {
        patches.clone_from(&tool.patches);
        for change in &mut patches {
            change.file = relative(&change.file, root);
        }
    }
    let child = if kind == Kind::Agent { tool.child.clone() } else { None };
    let mut previews = Vec::new();
    if kind != Kind::Run && patches.is_empty() {
        let input = match kind {
            Kind::Search | Kind::Web => [tool.pattern.as_str(), path.as_str()].into_iter()
                .filter(|s| !s.is_empty()).collect::<Vec<_>>().join("  ·  "),
            _ if !files.is_empty() => files.join("\n"),
            _ => tool.description.clone(),
        };
        let range = if kind == Kind::Read { tool.description.clone() } else { String::new() };
        previews.push(ResultPreview { input, range, text: tool.output.clone() });
    }
    Step { kind, title, detail, status, start: tool.start, end: tool.end, files, patches, child, command: tool.command.clone(), previews, output, exit: tool.exit }
}

/// Folds a step into the one before when both are finished reads (or searches).
fn push(steps: &mut Vec<Step>, step: Step) {
    if let Some(last) = steps.last_mut()
        && last.kind == step.kind
        && matches!(step.kind, Kind::Read | Kind::Search)
        && last.status == Status::Done
        && step.status == Status::Done
    {
        for f in step.files {
            if !last.files.contains(&f) {
                last.files.push(f);
            }
        }
        last.end = step.end.or(last.end);
        last.previews.extend(step.previews);
        if last.kind == Kind::Read {
            last.title = if last.files.len() == 1 { format!("Read {}", split(&last.files[0]).1) } else { format!("Read {} files", last.files.len()) };
        } else {
            last.title = "Searched".to_owned();
        }
        last.detail = folders(&last.files);
        return;
    }
    steps.push(step);
}

fn limit_preview(text: &mut String) {
    if text.len() > PREVIEW_BYTES {
        text.truncate(text.floor_char_boundary(PREVIEW_BYTES));
        text.push_str("\n… Preview truncated");
    }
}

/// The timeline from user message `from` up to (not including) `until`. `msgs` is oldest first.
fn build(msgs: &[Msg], from: &str, until: Option<&str>, root: &str) -> Activity {
    let start = msgs.iter().position(|m| m.id() == Some(from)).unwrap_or(0);
    let end = until.and_then(|u| msgs.iter().position(|m| m.id() == Some(u))).filter(|&e| e >= start).unwrap_or(msgs.len());
    let mut a = Activity::default();
    let mut finished = false;
    for m in &msgs[start..end] {
        match m {
            Msg::User { time, text, .. } => {
                if a.start == 0.0 {
                    a.start = *time;
                }
                finished = false;
                let first = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("(no text)");
                push(&mut a.steps, Step {
                    kind: Kind::Prompt,
                    title: first.chars().take(200).collect(),
                    detail: String::new(),
                    status: Status::Done,
                    start: *time,
                    end: Some(*time),
                    files: Vec::new(),
                    patches: Vec::new(),
                    child: None,
                    command: String::new(),
                    previews: vec![ResultPreview { input: String::new(), range: String::new(), text: text.clone() }],
                    output: String::new(),
                    exit: None,
                });
            }
            Msg::Assistant { done, agent, model, parts, .. } => {
                finished = false;
                if !agent.is_empty() {
                    a.agent = agent.clone();
                }
                if !model.is_empty() {
                    a.model = model.clone();
                }
                a.between = None;
                let mut reply = String::new();
                for part in parts {
                    match part {
                        Part::Tool(tool) => push(&mut a.steps, step_from(tool, root)),
                        Part::Text(text) if !text.trim().is_empty() => {
                            if !reply.is_empty() {
                                reply.push_str("\n\n");
                            }
                            reply.push_str(text.trim());
                        }
                        Part::Text(_) | Part::Thinking => {}
                    }
                }
                if !reply.is_empty() {
                    limit_preview(&mut reply);
                    a.said = reply;
                }
                if !done {
                    a.between = match parts.last() {
                        Some(Part::Text(_)) => Some("Writing"),
                        Some(Part::Tool(t)) if !matches!(t.status.as_str(), "running" | "pending") => Some("Thinking"),
                        Some(Part::Tool(_)) => None,
                        Some(Part::Thinking) | None => Some("Thinking"),
                    };
                }
            }
            Msg::Idle { time, error } => {
                finished = true;
                a.end = Some(*time);
                a.error = error.clone();
                a.between = None;
            }
            Msg::Other { .. } => {}
        }
    }
    if !finished {
        a.end = None;
        a.error = None;
    }
    a
}

/// Pages back from the newest message, so the latest turn (the usual pick) is the cheapest.
fn messages(ep: &Endpoint, session: &str, from: Option<&str>) -> Result<Vec<Msg>, String> {
    let base = format!("/api/session/{}/message?limit=50", encode(session));
    let mut path = format!("{base}&order=desc");
    let mut msgs = Vec::new();
    // A cap keeps a very long session (or a server that keeps handing out cursors) bounded.
    for _ in 0..40 {
        let (page, next) = parse_page(&ep.get(&path)?)?;
        let done = page.is_empty() || from.is_some_and(|id| page.iter().any(|m| m.id() == Some(id)));
        msgs.extend(page);
        match next {
            Some(cursor) if !done => path = format!("{base}&cursor={}", encode(&cursor)),
            _ => break,
        }
    }
    msgs.reverse();
    if let Some(id) = from && !msgs.iter().any(|m| m.id() == Some(id)) {
        return Err("Turn outside available message history".into());
    }
    Ok(msgs)
}

fn child_edits(ep: &Endpoint, parent: &str, child: &str, root: &str) -> Result<Vec<Step>, String> {
    let body = ep.get(&format!("/api/session/{}", encode(child)))?;
    let doc = rune_json::parse(&body).map_err(|e| e.to_string())?;
    if s(doc.root(), "/data/parentID") != parent {
        return Err("Unrelated session".into());
    }
    let dir = s(doc.root(), "/data/location/directory");
    let mut steps = build(&messages(ep, child, None)?, "", None, dir).steps;
    steps.retain(|step| step.kind == Kind::Edit && step.status == Status::Done);
    for step in &mut steps {
        for file in step.files.iter_mut().chain(step.patches.iter_mut().map(|c| &mut c.file)) {
            if !file.starts_with('/') && !std::path::Path::new(file).is_absolute() && !dir.is_empty() {
                *file = relative(&format!("{dir}/{file}"), root);
            }
        }
    }
    Ok(steps)
}

/// A finished subagent's edits, as of the newest call to it that a timeline holds.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ChildKey {
    url: String,
    parent: String,
    child: String,
    newest: u64,
    root: String,
}

/// Finished subagents' edits. Without it, every event of a live turn would re-read each
/// subagent's whole history. A child that runs again is called again, which changes its key.
static CHILD_EDITS: LazyLock<Mutex<HashMap<ChildKey, Vec<Step>>>> = LazyLock::new(Mutex::default);
const CHILD_EDITS_MAX: usize = 256;

fn cached_child_edits(ep: &Endpoint, parent: &str, child: &str, root: &str, key: Option<&ChildKey>) -> Result<Vec<Step>, String> {
    if let Some(key) = key
        && let Some(edits) = CHILD_EDITS.lock().ok().and_then(|cache| cache.get(key).cloned())
    {
        return Ok(edits);
    }
    let edits = child_edits(ep, parent, child, root)?;
    if let Some(key) = key
        && let Ok(mut cache) = CHILD_EDITS.lock()
    {
        if cache.len() >= CHILD_EDITS_MAX {
            cache.clear();
        }
        cache.insert(key.clone(), edits.clone());
    }
    Ok(edits)
}

pub fn load_activity(ep: &Endpoint, session: &str, from: &str, until: Option<&str>, root: &str) -> Result<Activity, String> {
    let msgs = messages(ep, session, Some(from))?;
    let end = until.and_then(|id| msgs.iter().find_map(|m| match m {
        Msg::User { id: next, time, .. } if next == id => Some(*time),
        _ => None,
    })).unwrap_or(f64::INFINITY);
    let mut activity = build(&msgs, from, until, root);
    // Per child: the newest call to it in this timeline, and whether any call still runs.
    let mut calls: HashMap<&str, (f64, bool)> = HashMap::new();
    for step in &activity.steps {
        if let Some(id) = &step.child {
            let call = calls.entry(id).or_insert((step.start, false));
            call.0 = call.0.max(step.start);
            call.1 |= step.status == Status::Running;
        }
    }
    let finished: HashMap<String, ChildKey> = calls.into_iter()
        .filter(|(_, (_, running))| !running)
        .map(|(id, (newest, _))| (id.to_owned(), ChildKey { url: ep.url.clone(), parent: session.to_owned(), child: id.to_owned(), newest: newest.to_bits(), root: root.to_owned() }))
        .collect();
    let mut children = HashMap::new();
    // A resumed child can belong to several turns. Attribute each edit to just one call.
    for step in activity.steps.iter_mut().rev() {
        let Some(id) = &step.child else { continue };
        if children.len() >= 16 && !children.contains_key(id) {
            step.detail = "Child history limit reached".into();
            continue;
        }
        let (until, result) = children.entry(id.clone()).or_insert_with(|| (end, cached_child_edits(ep, session, id, root, finished.get(id))));
        let Ok(edits) = result else {
            step.detail = "Child history unavailable".into();
            continue;
        };
        for edit in edits.iter().filter(|e| e.start >= step.start && e.start < *until) {
            step.patches.extend_from_slice(&edit.patches);
            for file in &edit.files {
                if !step.files.contains(file) {
                    step.files.push(file.clone());
                }
            }
        }
        *until = step.start;
        if !step.files.is_empty() {
            step.detail = folders(&step.files);
        }
    }
    Ok(activity)
}

/// `0:51`, `12:03`, `1:02:03`.
pub fn clock(ms: f64) -> String {
    let secs = (ms / 1000.0).max(0.0) as u64;
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

/// A step made up for scenes and tests.
pub fn made_up(kind: Kind, title: &str, detail: &str, status: Status, start: f64, files: &[&str]) -> Step {
    Step {
        kind,
        title: title.to_owned(),
        detail: detail.to_owned(),
        status,
        start,
        end: (status != Status::Running).then_some(start + 2_000.0),
        files: files.iter().map(|f| (*f).to_owned()).collect(),
        patches: Vec::new(),
        child: None,
        command: if kind == Kind::Run { title.to_owned() } else { String::new() },
        previews: if kind == Kind::Prompt {
            vec![ResultPreview { input: String::new(), range: String::new(), text: title.to_owned() }]
        } else { Vec::new() },
        output: String::new(),
        exit: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r#"{"cursor":{"next":"c2"},"data":[
        {"id":"msg_u2","type":"user","time":{"created":9000},"text":"next turn"},
        {"id":"msg_i","type":"idle","time":{"created":8000},"outcome":"succeeded"},
        {"id":"msg_a2","type":"assistant","agent":"build","model":{"id":"opus"},"time":{"created":5000,"completed":7000},"content":[
            {"type":"tool","name":"shell","state":{"status":"completed","input":{"command":"cd /r/app && cargo test retry\ngit status"},"content":[{"type":"text","text":"1 failed"}],"metadata":{"exit":101}},"time":{"created":5000,"completed":6000}},
            {"type":"text","text":"Capped the **delay**.\n\nMore words."},
            {"type":"text","text":"See `retry.rs`."}
        ]},
        {"id":"msg_a1","type":"assistant","agent":"build","model":{"id":"opus"},"time":{"created":2000,"completed":4000},"content":[
            {"type":"reasoning","text":"hm"},
            {"type":"tool","name":"read","state":{"status":"completed","input":{"path":"/r/src/net/a.rs","offset":12,"limit":4},"content":[{"text":"fn retry() {}"}]},"time":{"created":2000,"completed":2100}},
            {"type":"tool","name":"read","state":{"status":"completed","input":{"path":"/r/tests/b.rs"},"output":"test"},"time":{"created":2200,"completed":2300}},
            {"type":"tool","name":"edit","state":{"status":"completed","input":{"path":"src/net/a.rs"},"metadata":{"files":[{"file":"src/net/a.rs"}]}},"time":{"created":3000,"completed":3100}}
        ]},
        {"id":"msg_u1","type":"user","time":{"created":1000},"text":"\n Add jitter \nplease"}
    ]}"#;

    fn page() -> Vec<Msg> {
        let (mut msgs, next) = parse_page(PAGE).unwrap();
        assert_eq!(next.as_deref(), Some("c2"));
        msgs.reverse();
        msgs
    }

    #[test]
    fn builds_one_turn_and_merges_reads() {
        let a = build(&page(), "msg_u1", Some("msg_u2"), "/r");
        let titles: Vec<&str> = a.steps.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, ["Add jitter", "Read 2 files", "Edited a.rs", "cargo test retry"]);
        assert_eq!(a.steps[1].detail, "src/net/  ·  tests/");
        assert_eq!(a.steps[0].previews[0].text, "\n Add jitter \nplease");
        assert_eq!(a.steps[1].previews[0].text, "fn retry() {}");
        assert_eq!(a.steps[1].previews[0].range, "Requested lines 12–15");
        assert_eq!(a.steps[1].previews[1].input, "tests/b.rs");
        assert_eq!(a.steps[1].previews[1].text, "test");
        assert_eq!(a.steps[3].status, Status::Failed);
        assert_eq!(a.steps[3].detail, "exit 101");
        assert_eq!(a.steps[3].command, "cd /r/app && cargo test retry\ngit status");
        assert_eq!(a.steps[3].output, "1 failed");
        assert_eq!((a.agent.as_str(), a.model.as_str()), ("build", "opus"));
        assert_eq!(a.said, "Capped the **delay**.\n\nMore words.\n\nSee `retry.rs`.");
        assert_eq!((a.start, a.end), (1000.0, Some(8000.0)));
        assert_eq!(a.phase(false), Phase::Failed, "the last check failed");
        assert_eq!(a.last_run(), Some(3));
    }

    #[test]
    fn merged_searches_keep_each_query_and_result() {
        let mut steps = Vec::new();
        for pattern in ["retry", "delay"] {
            let tool = Tool { name: "grep".into(), path: "/r/src".into(), pattern: pattern.into(),
                output: format!("found {pattern}"), ..Tool::default() };
            push(&mut steps, step_from(&tool, "/r"));
        }
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].previews[0].input, "retry  ·  src");
        assert_eq!(steps[0].previews[1].text, "found delay");
    }

    #[test]
    fn a_turn_still_going_has_no_end_and_says_what_it_does() {
        let mut msgs = page();
        msgs.truncate(3); // up to msg_a2, before the idle marker
        if let Some(Msg::Assistant { done, parts, .. }) = msgs.last_mut() {
            *done = false;
            parts.retain(|p| matches!(p, Part::Tool(_)));
        }
        let a = build(&msgs, "msg_u1", None, "/r");
        assert_eq!(a.end, None);
        assert_eq!(a.between, Some("Thinking"), "the last tool finished, so it's thinking");
        assert_eq!(a.phase(true), Phase::Running);
    }

    #[test]
    fn failed_turns_keep_the_reason() {
        let body = r#"{"data":[{"id":"m","type":"idle","time":{"created":5},"outcome":"failed","error":{"message":"You've hit your limit\nmore"}}]}"#;
        let (msgs, _) = parse_page(body).unwrap();
        let a = build(&msgs, "nope", None, "/");
        assert_eq!(a.error.as_deref(), Some("You've hit your limit"));
        assert_eq!(a.phase(false), Phase::Failed);
    }

    #[test]
    fn only_completed_edits_supply_patches_and_metadata_wins_over_input() {
        let body = r#"{"data":[{"type":"assistant","content":[
          {"type":"tool","name":"patch","state":{"status":"completed","input":{"patchText":"*** Update File: a.rs\n*** Add File: b.rs"},"metadata":{"files":[
            {"file":"/r/a.rs","patch":"one","additions":2},{"file":"/r/b.rs","patch":"two","status":"added"}
          ]}}},
          {"type":"tool","name":"edit","state":{"status":"error","metadata":{"files":[{"file":"a.rs","patch":"failed"}]}}},
          {"type":"tool","name":"write","state":{"status":"completed","input":{"path":"b.rs"}}}
        ]}]}"#;
        let (msgs, _) = parse_page(body).unwrap();
        let a = build(&msgs, "", None, "/r");
        assert_eq!(a.steps[0].title, "Edited 2 files");
        assert_eq!(a.steps[0].files, ["a.rs", "b.rs"]);
        assert_eq!(a.steps[0].patches[0].additions, 2);
        assert_eq!(a.steps[0].patches[1].file, "b.rs");
        assert!(a.steps[1].patches.is_empty() && a.steps[2].patches.is_empty());
    }

    #[test]
    fn patches_name_their_files() {
        let tool = Tool { name: "patch".into(), status: "completed".into(), files: vec!["/r/a.rs".into(), "/r/b/c.rs".into()], ..Tool::default() };
        let step = step_from(&tool, "/r/");
        assert_eq!(step.title, "Edited 2 files");
        assert_eq!(step.files, ["a.rs", "b/c.rs"]);
    }

    /// Serves canned replies on loopback and records each path asked for.
    fn serve(reply: fn(&str) -> String) -> (Endpoint, std::sync::Arc<Mutex<Vec<String>>>) {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let asked = std::sync::Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut first = String::new();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                reader.read_line(&mut first).unwrap();
                let mut line = String::new();
                while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                    line.clear();
                }
                let path = first.split(' ').nth(1).unwrap_or_default().to_owned();
                let body = reply(&path);
                log.lock().unwrap().push(path);
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        (Endpoint::local(url), asked)
    }

    #[test]
    fn a_finished_subagent_is_read_once() {
        let (ep, asked) = serve(|path| match path {
            p if p.starts_with("/api/session/ses_p/message") => r#"{"data":[
                {"id":"msg_a","type":"assistant","time":{"created":20},"content":[
                  {"type":"tool","name":"task","state":{"status":"completed","input":{"description":"Fix it"},"metadata":{"sessionID":"ses_c"}},"time":{"created":20}}
                ]},
                {"id":"msg_u","type":"user","time":{"created":10},"text":"go"}
            ]}"#.to_owned(),
            "/api/session/ses_c" => r#"{"data":{"parentID":"ses_p","location":{"directory":"/r"}}}"#.to_owned(),
            p if p.starts_with("/api/session/ses_c/message") => r#"{"data":[
                {"id":"msg_c","type":"assistant","time":{"created":30},"content":[
                  {"type":"tool","name":"edit","state":{"status":"completed","metadata":{"files":[{"file":"/r/a.rs","patch":"+x","additions":1}]}},"time":{"created":30}}
                ]}
            ]}"#.to_owned(),
            _ => r#"{"data":[]}"#.to_owned(),
        });
        for _ in 0..3 {
            let a = load_activity(&ep, "ses_p", "msg_u", None, "/r").unwrap();
            assert_eq!(a.steps[1].patches.len(), 1, "the child's edit is attributed to the call");
            assert_eq!(a.steps[1].files, ["a.rs"]);
        }
        let asked = asked.lock().unwrap();
        assert_eq!(asked.iter().filter(|p| p.as_str() == "/api/session/ses_c").count(), 1, "asked: {asked:?}");
        assert_eq!(asked.iter().filter(|p| p.starts_with("/api/session/ses_p/")).count(), 3);
    }

    #[test]
    fn small_helpers() {
        assert_eq!(command_title("cd /x/y && cargo test\nmore"), "cargo test");
        assert_eq!(command_title("cd /x; ls"), "ls");
        assert_eq!(command_title("git status"), "git status");
        assert_eq!(clock(51_000.0), "0:51");
        assert_eq!(clock(3_723_000.0), "1:02:03");
        assert_eq!(tail("héllo", 3), "llo");
        // Windows paths split and shorten like Unix ones.
        assert_eq!(split(r"C:\repo\src\a.rs"), (r"C:\repo\src\", "a.rs"));
        assert_eq!(relative(r"C:\repo\src\a.rs", r"C:\repo\"), r"src\a.rs");
        assert_eq!(relative("/repo/src/a.rs", "/repo"), "src/a.rs");
    }
}
