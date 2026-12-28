//! What the agent did in a turn: its prompt and tool calls in order, for the activity timeline.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use rune_json::Node;

use crate::client::{Endpoint, encode};
use crate::model::{Change, is_busy};
use crate::shell_edits::{self, Call, Snapshots, clean, gone_path};
use crate::work::{self, Write, written};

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
    /// The tool call's ID; empty for a prompt. Calls made at once can share a start time.
    pub id: String,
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
    /// Those of `files` that something else may have changed.
    pub shared: Vec<String>,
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
    /// Each file's whole change over the turn, and whether part of it came after OpenCode's diff of
    /// the turn stops.
    pub saved: Vec<(Change, bool)>,
    /// The selected history hit a worktree read or patch limit.
    pub worktree_history_limited: bool,
    /// Every subagent it called, and theirs: events from these refresh it.
    pub children: HashSet<String>,
}

/// The turn's state as the header shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Running,
    Failed,
    Done,
    /// It was running when OpenCode went away.
    Unknown,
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
    Assistant { id: String, time: f64, done: Option<f64>, agent: String, model: String, parts: Vec<Part>, snapshots: Option<(String, String)> },
    Idle { id: String, time: f64, error: Option<String> },
    /// A background command's result is one of these: its job and when it came.
    Other { id: String, job: Option<(String, f64)> },
}

impl Msg {
    fn id(&self) -> Option<&str> {
        match self {
            Msg::User { id, .. } | Msg::Assistant { id, .. } | Msg::Idle { id, .. } | Msg::Other { id, .. } => Some(id),
        }
    }

    /// Nothing more will be written to it.
    fn settled(&self) -> bool {
        match self {
            Msg::Assistant { done, parts, .. } => done.is_some()
                && !parts.iter().any(|p| matches!(p, Part::Tool(t) if matches!(t.status.as_str(), "streaming" | "running" | "pending"))),
            _ => true,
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
    id: String,
    name: String,
    status: String,
    path: String,
    command: String,
    workdir: String,
    pattern: String,
    description: String,
    files: Vec<String>,
    patches: Vec<Change>,
    child: Option<String>,
    exit: Option<i64>,
    output: String,
    start: f64,
    /// When it really started. Before that the model was still writing it.
    ran: f64,
    end: Option<f64>,
    /// What `execute` ran, and the commands and edits in it: each one's folder and what it does.
    script: String,
    nested: Vec<(String, String)>,
    /// It moved to the background and goes on after `end`.
    job: Option<String>,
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

/// OpenCode cuts the indentation that all of a recorded patch's lines share. The lines the tool was
/// given still have it, so this puts it back. `None` if there's nothing to add.
fn reindented(patch: &str, given: &[&str]) -> Option<String> {
    if !patch.starts_with("Index: ") {
        return None;
    }
    let indent = |line: &str| line.len() - line.trim_start().len();
    let mut indents: HashMap<&str, HashSet<&str>> = HashMap::new();
    for line in given {
        let (space, text) = line.split_at(indent(line));
        indents.entry(text).or_default().insert(space);
    }
    // Each line says what could be missing in front of it, and most agree on what is.
    let mut votes: HashMap<&str, usize> = HashMap::new();
    let start = patch.find("\n@@")? + 1;
    for line in patch[start..].lines().filter_map(|l| l.strip_prefix(['+', '-', ' '])) {
        let (space, text) = line.split_at(indent(line));
        for missing in indents.get(text).filter(|_| !text.is_empty()).into_iter().flatten().filter_map(|full| full.strip_suffix(space)) {
            *votes.entry(missing).or_default() += 1;
        }
    }
    let (missing, _) = votes.into_iter().max_by_key(|(missing, n)| (*n, std::cmp::Reverse(missing.len())))?;
    if missing.is_empty() {
        return None;
    }
    let mut out = patch[..start].to_owned();
    for line in patch[start..].split_inclusive('\n') {
        if line.starts_with(['+', '-', ' ']) && !line[1..].trim().is_empty() {
            out.push_str(&line[..1]);
            out.push_str(missing);
            out.push_str(&line[1..]);
        } else {
            out.push_str(line);
        }
    }
    Some(out)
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
    let (patch_text, old, new) = (input("patchText"), input("oldString"), input("newString"));
    let given: Vec<&str> = patch_text.lines().filter_map(|l| l.strip_prefix(['+', '-', ' '])).chain(old.lines()).chain(new.lines()).collect();
    for change in &mut patches {
        if let Some(patch) = reindented(&change.patch, &given) {
            change.patch = patch.into();
        }
    }
    let path = [input("path"), input("filePath")].into_iter().find(|v| !v.is_empty()).unwrap_or_default();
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
    let (nested, shells, used) = inner_calls(p);
    let script = input("code");
    let title = match (shells.as_slice(), used.is_empty()) {
        ([], true) => "Ran a script".to_owned(),
        ([], false) => format!("Used {}", used.join(", ")),
        ([one], _) => command_title(one),
        ([first, more @ ..], _) => format!("{} (+{} more)", command_title(first), more.len()),
    };
    // OpenCode saves no diff for `write`, only what it was given and whether the file was new.
    if name == "write" && patches.is_empty() && !path.is_empty()
        && let Some(content) = p.pointer("/state/input/content").and_then(|n| n.as_str())
    {
        patches.push(written(&path, content, output.starts_with("Created")));
    }
    let ran = matches!(name, "shell" | "bash") || !shells.is_empty();
    if ran {
        output = tail(&output, PREVIEW_BYTES);
    } else {
        limit_preview(&mut output);
    }
    Tool {
        id: s(p, "/id").to_owned(),
        name: name.to_owned(),
        status: state.map(|st| s(st, "/status")).unwrap_or_default().to_owned(),
        path,
        command: if name == "execute" { shells.join("\n\n") } else { input("command") },
        workdir: input("workdir"),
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
            "execute" => title,
            _ => input("description"),
        },
        files,
        patches,
        child: p.pointer("/state/metadata/sessionID").and_then(|v| v.as_str()).map(str::to_owned),
        exit: state.and_then(|st| st.pointer("/metadata/exit")).and_then(|n| n.as_i64()),
        output,
        start: num(p, "/time/created").unwrap_or(0.0),
        ran: num(p, "/time/ran").or_else(|| num(p, "/time/created")).unwrap_or(0.0),
        end: num(p, "/time/completed"),
        script,
        nested,
        job: ["/state/metadata/jobID", "/state/metadata/shellID"].into_iter().map(|key| s(p, key)).find(|id| !id.is_empty()).map(str::to_owned),
    }
}

/// What a script ran: its commands and edits with their folders, its commands alone, and the names
/// of the other tools it used. OpenCode records these once it's done.
fn inner_calls(p: Node<'_>) -> (Vec<(String, String)>, Vec<String>, Vec<String>) {
    let (mut nested, mut shells, mut used) = (Vec::new(), Vec::new(), Vec::new());
    for call in p.pointer("/state/metadata/toolCalls").and_then(|n| n.iter_array()).into_iter().flatten() {
        let tool = s(call, "/tool");
        match tool {
            "shell" | "bash" => {
                shells.push(s(call, "/input/command").to_owned());
                nested.push((s(call, "/input/workdir").to_owned(), s(call, "/input/command").to_owned()));
            }
            "edit" | "write" => nested.push((String::new(), format!("{tool} {}", s(call, "/input/path")))),
            "patch" => nested.push((String::new(), s(call, "/input/patchText").to_owned())),
            _ => {}
        }
        if !matches!(tool, "" | "shell" | "bash") && !used.iter().any(|name| name == tool) {
            used.push(tool.to_owned());
        }
    }
    (nested, shells, used)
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
                id: s(m, "/id").to_owned(),
                time,
                done: num(m, "/time/completed"),
                snapshots: m.pointer("/snapshot/files").and_then(|f| f.iter_array()).filter(|f| f.clone().next().is_some())
                    .map(|_| (s(m, "/snapshot/start").to_owned(), s(m, "/snapshot/end").to_owned())).filter(|(a, b)| !a.is_empty() && !b.is_empty()),
                agent: s(m, "/agent").to_owned(),
                model: s(m, "/model/id").to_owned(),
                parts,
            }
        }
        "idle" => {
            let failed = s(m, "/outcome") == "failed";
            let why = s(m, "/error/message").lines().next().unwrap_or_default();
            Msg::Idle { id: s(m, "/id").to_owned(), time, error: failed.then(|| if why.is_empty() { "The agent stopped with an error".to_owned() } else { why.to_owned() }) }
        }
        _ => Msg::Other {
            id: s(m, "/id").to_owned(),
            job: Some(s(m, "/metadata/jobID")).filter(|job| !job.is_empty()).map(|job| (job.to_owned(), time)),
        },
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
    let lines = || command.lines().map(str::trim).filter(|l| !l.is_empty());
    // Going somewhere first says little about a command.
    let line = lines().find(|l| !l.starts_with("cd ") || l.contains(['&', ';'])).or_else(|| lines().next()).unwrap_or("Command");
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
    let path = if tool.path.is_empty() { String::new() } else { placed(&tool.path, root, root) };
    let mut files = Vec::new();
    for file in &tool.files {
        let file = placed(file, root, root);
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
        "execute" => (if tool.command.is_empty() { Kind::Other } else { Kind::Run }, tool.description.clone(), String::new()),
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
            change.file = placed(&change.file, root, root);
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
    Step { kind, id: tool.id.clone(), title, detail, status, start: tool.start, end: tool.end, files, patches, shared: Vec::new(), child, command: tool.command.clone(), previews, output, exit: tool.exit }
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
                    id: String::new(),
                    title: first.chars().take(200).collect(),
                    detail: String::new(),
                    status: Status::Done,
                    start: *time,
                    end: Some(*time),
                    files: Vec::new(),
                    patches: Vec::new(),
                    shared: Vec::new(),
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
                if done.is_none() {
                    a.between = match parts.last() {
                        Some(Part::Text(_)) => Some("Writing"),
                        Some(Part::Tool(t)) if !matches!(t.status.as_str(), "running" | "pending") => Some("Thinking"),
                        Some(Part::Tool(_)) => None,
                        Some(Part::Thinking) | None => Some("Thinking"),
                    };
                }
            }
            Msg::Idle { time, error, .. } => {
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

/// A session's messages as last read, oldest first, and where the older ones continue.
struct Seen {
    msgs: Vec<Msg>,
    older: Option<String>,
}

/// So a live reload only asks for what's new or can still change, not every prompt and the images
/// attached to it again. Kept for the last few sessions on screen.
static SEEN: LazyLock<Mutex<HashMap<String, Arc<Seen>>>> = LazyLock::new(Mutex::default);
// Tests run side by side and share it; a small one would be cleared under them.
const SEEN_CACHED: usize = if cfg!(test) { 64 } else { 4 };
/// The most messages one read takes, so a very long session (or a server that keeps handing
/// out cursors) stays bounded.
const MESSAGES_MAX: usize = 2000;
/// How far back a selected turn is looked for.
const MESSAGES_SEARCHED: usize = 50_000;

/// A session's messages, oldest first. Pages back from the newest, so the latest turn (the usual
/// pick) is the cheapest. Stops at message `from`, and says where the older ones continue.
/// Without `from` it reads them all.
fn messages(ep: &Endpoint, session: &str, from: Option<&str>) -> Result<(Vec<Msg>, Option<String>), String> {
    let key = format!("{}\n{session}", ep.url);
    let seen = from.and_then(|_| SEEN.lock().ok()?.get(&key).cloned());
    let (msgs, next) = pages(ep, session, None, from, seen.as_deref())?;
    if let Some(id) = from {
        if !msgs.iter().any(|m| m.id() == Some(id)) {
            return Err("Turn outside available message history".into());
        }
        if let Ok(mut cache) = SEEN.lock() {
            if cache.len() >= SEEN_CACHED && !cache.contains_key(&key) {
                cache.clear();
            }
            cache.insert(key, Arc::new(Seen { msgs: msgs.clone(), older: next.clone() }));
        }
    }
    Ok((msgs, next))
}

fn pages(ep: &Endpoint, session: &str, cursor: Option<&str>, from: Option<&str>, seen: Option<&Seen>) -> Result<(Vec<Msg>, Option<String>), String> {
    let base = format!("/api/session/{}/message?limit=", encode(session));
    // Everything up to the first message still being written is as it will stay. A revert only
    // drops messages from the end, so meeting one of those ends the reading.
    let known: HashMap<&str, usize> = seen.iter().flat_map(|s| s.msgs.iter().take_while(|m| m.settled()).enumerate())
        .filter_map(|(i, m)| Some((m.id()?, i))).collect();
    let mut largest = 50;
    // Usually little is new: start small, so what's already here isn't sent again.
    let mut limit = if known.is_empty() { largest } else { 2 };
    let mut cursor = cursor.map(str::to_owned);
    let mut seen = seen;
    // Newest first until the end.
    let mut msgs: Vec<Msg> = Vec::new();
    let mut rest = None;
    // Looking for a turn goes much further back, or an old one in a long session would have no
    // activity.
    let max = if from.is_some() { MESSAGES_SEARCHED } else { MESSAGES_MAX };
    while msgs.len() < max {
        let (page, next) = parse_page(&crate::model::get_messages(ep, &base, cursor.as_deref(), &mut limit, &mut largest)?)?;
        let empty = page.is_empty();
        rest = next.filter(|_| !empty);
        for msg in page {
            if let Some(&i) = msg.id().and_then(|id| known.get(id))
                && let Some(seen) = seen.take()
            {
                // The rest of the page is in there too. An older `from` may not be, so the
                // check below reads on from where it ends.
                msgs.extend(seen.msgs[..=i].iter().rev().cloned());
                rest = seen.older.clone();
                break;
            }
            msgs.push(msg);
        }
        let found = from.is_some_and(|id| msgs.iter().any(|m| m.id() == Some(id)));
        match &rest {
            Some(next) if !found => cursor = Some(next.clone()),
            _ => break,
        }
        limit = (limit * 2).min(largest);
    }
    msgs.reverse();
    Ok((msgs, rest))
}

/// What part of a session did: its recorded edits, its commands, OpenCode's snapshots around them,
/// and its calls to subagents.
#[derive(Debug, Default)]
struct Work {
    edits: Vec<Write>,
    shells: Vec<Call>,
    snapshots: Vec<Snapshots>,
    calls: Vec<(String, f64)>,
}

/// When each background command's result came.
fn job_ends(msgs: &[Msg]) -> HashMap<String, f64> {
    msgs.iter().filter_map(|m| match m {
        Msg::Other { job, .. } => job.clone(),
        _ => None,
    }).collect()
}

fn work_in(msgs: &[Msg], jobs: &HashMap<String, f64>, session: &str, main: bool, dir: &str, root: &str) -> Work {
    let mut out = Work::default();
    for m in msgs {
        let Msg::Assistant { time, parts, done, snapshots, .. } = m else { continue };
        let first = out.shells.len();
        for part in parts {
            let Part::Tool(tool) = part else { continue };
            if let Some(id) = &tool.child {
                out.calls.push((id.clone(), tool.start));
            }
            if matches!(tool.name.as_str(), "shell" | "bash" | "execute") && let Some(end) = tool.end {
                let folder = std::path::Path::new(dir);
                let call = |place: &str, command: &str| Call {
                    session: session.to_owned(),
                    id: tool.id.clone(),
                    main,
                    start: tool.start,
                    ran: tool.ran,
                    end: tool.job.as_ref().and_then(|job| jobs.get(job)).map_or(end, |at| at.max(end)),
                    dir: if place.is_empty() { folder.to_owned() } else { folder.join(place) },
                    command: command.to_owned(),
                    output: tool.output.clone(),
                };
                if tool.name == "execute" {
                    out.shells.push(call("", &tool.script));
                    out.shells.extend(tool.nested.iter().map(|(place, command)| call(place, command)));
                } else {
                    out.shells.push(call(&tool.workdir, &tool.command));
                }
            }
            for mut change in step_from(tool, dir).patches {
                change.file = placed(&change.file, dir, root);
                out.edits.push(Write { session: session.to_owned(), id: tool.id.clone(), call: tool.start, at: tool.ran, change, exact: true, recorded: true, shared: false });
            }
        }
        if let (Some((from, to)), Some(at)) = (snapshots, done) && out.shells.len() > first {
            out.snapshots.push(Snapshots { from: from.clone(), to: to.clone(), start: *time, at: *at, calls: out.shells[first..].to_vec() });
        }
    }
    out
}

/// Windows takes either separator, so one name per file means picking one: `/`, as Git does.
/// `\\?\` paths don't take `/`.
pub fn slashed(path: &Path) -> String {
    let path = path.to_string_lossy();
    if cfg!(windows) && !path.starts_with(r"\\?\") { path.replace('\\', "/") } else { path.into_owned() }
}

/// A path as the session in `root` names it, from a session in `dir`: one spelling for each file.
fn placed(file: &str, dir: &str, root: &str) -> String {
    let full = if file.starts_with('/') || Path::new(file).is_absolute() || dir.is_empty() {
        file.to_owned()
    } else {
        format!("{dir}/{file}")
    };
    let path = Path::new(&full);
    // Without a `.` or `..` to resolve it stays as written, separators and all.
    let path = if path.has_root() && full.split(['/', '\\']).any(|part| part == "." || part == "..") { clean(path) } else { path.to_owned() };
    let full = slashed(&path);
    let named = relative(&full, &slashed(Path::new(root)));
    if named != full {
        return named;
    }
    if path.has_root() && path == Path::new(root) {
        return file.to_owned();
    }
    // A symlink can lead into the session folder by another name.
    if path.has_root()
        && let (Some(folder), Some(name)) = (path.parent().and_then(gone_path), path.file_name())
        && let Ok(root) = Path::new(root).canonicalize()
        && let Ok(rest) = folder.join(name).strip_prefix(&root)
    {
        return slashed(rest);
    }
    named
}

/// Finished work by a key that changes when there's more of it. Without it, every event of a live
/// turn would re-read whole histories.
static WORK: LazyLock<Mutex<HashMap<String, Arc<Work>>>> = LazyLock::new(Mutex::default);
const WORK_CACHED: usize = 256;
/// Subagents read for one timeline, theirs included.
const CHILDREN_MAX: usize = 64;

fn cached(key: Option<String>, load: impl FnOnce() -> Result<Work, String>) -> Result<Arc<Work>, String> {
    if let Some(key) = &key
        && let Some(known) = WORK.lock().ok().and_then(|cache| cache.get(key).cloned())
    {
        return Ok(known);
    }
    let work = Arc::new(load()?);
    if let Some(key) = key
        && let Ok(mut cache) = WORK.lock()
    {
        if cache.len() >= WORK_CACHED {
            cache.clear();
        }
        cache.insert(key, work.clone());
    }
    Ok(work)
}

/// A subagent's work. The call that started one can't say it's done (a background call completes at
/// once, while its subagent is only starting), so it's kept only while the session is idle.
fn load_child(ep: &Endpoint, parent: &str, child: &str, root: &str) -> Result<Arc<Work>, String> {
    let body = ep.get(&format!("/api/session/{}", encode(child)))?;
    let doc = rune_json::parse(&body).map_err(|e| e.to_string())?;
    let info = doc.root().get("data").ok_or("OpenCode sent an unexpected reply")?;
    if s(info, "/parentID") != parent {
        return Err("Unrelated session".into());
    }
    let key = num(info, "/time/updated").filter(|_| !is_busy(info)).map(|updated| format!("{}\n{child}\n{updated}\n{root}", ep.url));
    cached(key, || {
        let (msgs, _) = messages(ep, child, None)?;
        Ok(work_in(&msgs, &job_ends(&msgs), child, false, s(info, "/location/directory"), root))
    })
}

/// A session's subagents, theirs included.
#[derive(Default)]
struct Family {
    /// Each member, and the subagent the session itself called to get it.
    top: HashMap<String, String>,
    work: Vec<Arc<Work>>,
}

impl Family {
    fn add(&mut self, ep: &Endpoint, parent: &str, child: &str, top: &str, root: &str) -> Result<(), String> {
        self.top.insert(child.to_owned(), top.to_owned());
        let work = load_child(ep, parent, child, root)?;
        self.work.push(work.clone());
        for (id, _) in &work.calls {
            if self.top.len() < CHILDREN_MAX && !self.top.contains_key(id) {
                // One that can't be read leaves the others.
                let _ = self.add(ep, child, id, top, root);
            }
        }
        Ok(())
    }
}

/// When OpenCode's diff of the range stops: the first idle after its last prompt. A background
/// subagent works on past it, and wakes the agent again when it finishes.
fn diff_end(msgs: &[Msg], until: usize) -> f64 {
    let last = msgs[..until].iter().rposition(|m| matches!(m, Msg::User { .. })).unwrap_or(0);
    msgs[last..].iter().find_map(|m| match m {
        Msg::Idle { time, .. } => Some(*time),
        _ => None,
    }).unwrap_or(f64::INFINITY)
}

pub fn load_activity(ep: &Endpoint, session: &str, from: &str, until: Option<&str>, root: &str) -> Result<Activity, String> {
    let (mut msgs, older) = messages(ep, session, Some(from))?;
    let first = msgs.iter().position(|m| m.id() == Some(from)).unwrap_or(0);
    let before: Vec<Msg> = msgs.drain(..first).collect();
    let end = until.and_then(|id| msgs.iter().position(|m| m.id() == Some(id))).unwrap_or(msgs.len());
    let cutoff = diff_end(&msgs, end);
    let mut activity = build(&msgs, from, until, root);
    // Earlier turns say what each file held when this one began. They don't change any more.
    // Only a background command of theirs can still finish.
    let mut jobs = job_ends(&msgs);
    let earlier = cached(Some(format!("{}\n{session}\n{from}\n{root}\n{}", ep.url, jobs.len())), || {
        let mut all = match &older {
            Some(cursor) => pages(ep, session, Some(cursor), None, None)?.0,
            None => Vec::new(),
        };
        all.extend(before);
        jobs.extend(job_ends(&all));
        Ok(work_in(&all, &jobs, session, true, root, root))
    }).unwrap_or_default();
    let own = Arc::new(work_in(&msgs, &job_ends(&msgs), session, true, root, root));

    let mut family = Family::default();
    let mut unread: HashMap<String, &str> = HashMap::new();
    // This turn's subagents first, in case there are too many.
    let here = activity.steps.iter().filter_map(|step| step.child.clone());
    let mut wanted: Vec<String> = Vec::new();
    for id in here.chain(own.calls.iter().chain(&earlier.calls).rev().map(|(id, _)| id.clone())) {
        if !wanted.contains(&id) {
            wanted.push(id);
        }
    }
    for id in wanted {
        if family.top.len() >= CHILDREN_MAX && !family.top.contains_key(&id) {
            unread.insert(id, "Child history limit reached");
        } else if !family.top.contains_key(&id) && family.add(ep, session, &id, &id, root).is_err() {
            unread.insert(id, "Child history unavailable");
        }
    }

    // The step each call belongs to. A resumed subagent's work goes to the latest call before it,
    // which can be past the next prompt.
    let owner = {
        let steps: Vec<(Kind, f64, String, Option<String>)> = activity.steps.iter().map(|s| (s.kind, s.start, s.id.clone(), s.child.clone())).collect();
        let (own, earlier, top) = (own.clone(), earlier.clone(), family.top.clone());
        move |who: &str, call: f64, id: &str| -> Option<usize> {
            if who == session {
                return steps.iter().position(|(kind, start, own, _)| matches!(kind, Kind::Edit | Kind::Run | Kind::Other) && *start == call && own == id);
            }
            let top = top.get(who)?;
            let latest = earlier.calls.iter().chain(&own.calls).filter(|(id, start)| id == top && *start <= call).map(|(_, start)| *start).reduce(f64::max)?;
            steps.iter().position(|(_, start, _, child)| child.as_ref() == Some(top) && *start == latest)
        }
    };
    let work = || [&earlier, &own].into_iter().chain(&family.work);
    let calls: Vec<Call> = work().flat_map(|w| w.shells.iter().cloned()).collect();
    let folder = std::path::Path::new(root);
    let mut writes: Vec<Write> = work().flat_map(|w| w.edits.iter().cloned()).collect();
    let shell_edits::WorktreeHistory { writes: mut found, limited, .. } =
        shell_edits::find(&calls, folder, crate::recorder::store().as_deref(), |c| owner(&c.session, c.start, &c.id).is_some());
    activity.worktree_history_limited = limited;
    // OpenCode's diff of the turn has what commands did in its own folder until it stops, but not
    // which subagent did it. What others ran meanwhile helps tell.
    let ours = |s: &Snapshots| s.calls.iter().any(|c| owner(&c.session, c.start, &c.id).is_some());
    let theirs: Vec<&Snapshots> = family.work.iter().flat_map(|w| &w.snapshots).filter(|s| ours(s)).collect();
    let steps: Vec<&Snapshots> = work().flat_map(|w| &w.snapshots)
        .filter(|s| (s.at > cutoff && ours(s)) || theirs.iter().any(|t| s.start < t.at && t.start < s.at)).collect();
    if !steps.is_empty() {
        let edits: Vec<(PathBuf, f64)> = writes.iter().map(|w| (folder.join(&w.change.file), w.at)).collect();
        found.extend(shell_edits::between_snapshots(&steps, &edits, &shell_edits::snapshot_repos(&project(ep, session)), folder));
    }
    for w in &mut found {
        w.change.file = placed(&w.change.file, root, root);
    }
    writes.extend(found);

    let mut by_step: Vec<Vec<Write>> = vec![Vec::new(); activity.steps.len()];
    let mut turn: Vec<Write> = Vec::new();
    for w in work::settle(writes) {
        if let Some(i) = owner(&w.session, w.call, &w.id) {
            by_step[i].push(w.clone());
            turn.push(w);
        }
    }
    for (step, writes) in activity.steps.iter_mut().zip(by_step) {
        if let Some(why) = step.child.as_ref().and_then(|id| unread.get(id)) {
            step.detail = (*why).into();
        }
        if writes.is_empty() {
            continue;
        }
        step.patches = work::net(writes.iter().map(|w| (&w.change, false))).into_iter().map(|(c, _)| c).collect();
        for w in &writes {
            if !step.files.contains(&w.change.file) {
                step.files.push(w.change.file.clone());
            }
            if w.shared && !step.shared.contains(&w.change.file) {
                step.shared.push(w.change.file.clone());
            }
        }
        if !matches!(step.kind, Kind::Run | Kind::Other) {
            step.detail = folders(&step.files);
        } else if step.detail.is_empty() {
            step.detail = format!("Changed {}", folders(&step.files));
        }
    }
    activity.saved = work::net(turn.iter().map(|w| (&w.change, w.at > cutoff)));
    let called: HashSet<&String> = activity.steps.iter().filter_map(|step| step.child.as_ref()).collect();
    activity.children = family.top.iter().filter(|(_, top)| called.contains(top)).map(|(id, _)| id.clone()).collect();
    Ok(activity)
}

/// The project a session belongs to, which names its snapshots.
fn project(ep: &Endpoint, session: &str) -> String {
    let body = ep.get(&format!("/api/session/{}", encode(session))).unwrap_or_default();
    rune_json::parse(&body).map(|doc| s(doc.root(), "/data/projectID").to_owned()).unwrap_or_default()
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
        id: String::new(),
        title: title.to_owned(),
        detail: detail.to_owned(),
        status,
        start,
        end: (status != Status::Running).then_some(start + 2_000.0),
        files: files.iter().map(|f| (*f).to_owned()).collect(),
        patches: Vec::new(),
        shared: Vec::new(),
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
            *done = None;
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

    fn count(asked: &Mutex<Vec<String>>, start: &str) -> usize {
        asked.lock().unwrap().iter().filter(|p| p.starts_with(start)).count()
    }

    const CALL: &str = r#"{"data":[
        {"id":"msg_a","type":"assistant","time":{"created":20},"content":[
          {"type":"tool","name":"subagent","state":{"status":"completed","input":{"description":"Fix it"},"metadata":{"sessionID":"ses_c","status":"running"}},"time":{"created":20,"completed":21}}
        ]},
        {"id":"msg_u","type":"user","time":{"created":10},"text":"go"}
    ]}"#;

    #[test]
    fn a_reload_reads_back_only_to_what_it_has_already_seen() {
        let (ep, asked) = serve(|path| {
            let step = |id: &str, done: bool| format!(r#"{{"id":"{id}","type":"assistant","time":{{"created":2{}}}}}"#, if done { r#","completed":3"# } else { "" });
            let user = || r#"{"id":"msg_1","type":"user","time":{"created":1},"text":"go"}"#.to_owned();
            let page = |newest_first: &[String]| format!(r#"{{"data":[{}],"cursor":{{"next":"c"}}}}"#, newest_first.join(","));
            match path {
                p if p.ends_with("limit=50&order=desc") => page(&[step("msg_3", false), step("msg_2", true), user()]),
                p if p.ends_with("limit=2&order=desc") => page(&[step("msg_4", false), step("msg_3", true)]),
                p if p.ends_with("limit=4&cursor=c") => page(&[step("msg_2", true), user()]),
                _ => r#"{"data":[]}"#.to_owned(),
            }
        });
        let ids = |msgs: &[Msg]| msgs.iter().filter_map(|m| m.id().map(str::to_owned)).collect::<Vec<_>>();
        assert_eq!(ids(&messages(&ep, "ses_seen", Some("msg_1")).unwrap().0), ["msg_1", "msg_2", "msg_3"]);
        asked.lock().unwrap().clear();
        let (msgs, _) = messages(&ep, "ses_seen", Some("msg_1")).unwrap();
        assert_eq!(ids(&msgs), ["msg_1", "msg_2", "msg_3", "msg_4"]);
        // msg_3 was still being written, so it's read again; msg_2 and the prompt come from before.
        assert_eq!(asked.lock().unwrap().len(), 2, "asked: {asked:?}");
    }

    #[test]
    fn a_reload_reads_past_what_it_has_seen_for_an_older_turn() {
        let (ep, asked) = serve(|path| {
            let user = |n: u32| format!(r#"{{"id":"msg_{n}","type":"user","time":{{"created":{n}}},"text":"go"}}"#);
            let page = |m: String, next: &str| format!(r#"{{"data":[{m}],"cursor":{{"next":"{next}"}}}}"#);
            match path {
                p if p.ends_with("&order=desc") => page(user(2), "c2"),
                p if p.ends_with("&cursor=c2") => page(user(1), "c1"),
                _ => r#"{"data":[]}"#.to_owned(),
            }
        });
        messages(&ep, "ses_older", Some("msg_2")).unwrap();
        asked.lock().unwrap().clear();
        let (msgs, _) = messages(&ep, "ses_older", Some("msg_1")).unwrap();
        assert_eq!(msgs.iter().filter_map(Msg::id).collect::<Vec<_>>(), ["msg_1", "msg_2"]);
        assert_eq!(asked.lock().unwrap().len(), 2, "asked: {asked:?}");
    }

    /// A background call completes at once, so only the subagent itself says whether it's done.
    #[test]
    fn a_working_subagent_is_read_again_and_an_idle_one_once() {
        static READS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let (ep, asked) = serve(|path| match path {
            p if p.starts_with("/api/session/ses_p/message") => CALL.to_owned(),
            "/api/session/ses_c" => {
                let time = if READS.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 { r#"{"updated":22,"busy":21}"# } else { r#"{"updated":40,"busy":21,"idle":40}"# };
                format!(r#"{{"data":{{"parentID":"ses_p","location":{{"directory":"/r"}},"time":{time}}}}}"#)
            }
            // Nothing yet on the first read.
            p if p.starts_with("/api/session/ses_c/message") && READS.load(std::sync::atomic::Ordering::SeqCst) > 1 => r#"{"data":[
                {"id":"msg_c","type":"assistant","time":{"created":30},"content":[
                  {"type":"tool","name":"edit","state":{"status":"completed","metadata":{"files":[{"file":"/r/a.rs","patch":"+x","additions":1}]}},"time":{"created":30}}
                ]}
            ]}"#.to_owned(),
            _ => r#"{"data":[]}"#.to_owned(),
        });
        let load = || load_activity(&ep, "ses_p", "msg_u", None, "/r").unwrap();
        assert!(load().steps[1].patches.is_empty());
        for _ in 0..3 {
            let a = load();
            assert_eq!(a.steps[1].patches.len(), 1, "the child's edit is attributed to the call");
            assert_eq!(a.steps[1].files, ["a.rs"]);
            assert!(a.children.contains("ses_c"));
        }
        assert_eq!(count(&asked, "/api/session/ses_c/message"), 2, "asked: {asked:?}");
    }

    #[test]
    fn a_turn_far_back_in_a_long_session_still_has_activity() {
        let (ep, _) = serve(|path| {
            let page: u32 = path.rsplit_once("cursor=").map_or(0, |(_, n)| n.parse().unwrap());
            if !path.starts_with("/api/session/ses_long/message") {
                r#"{"data":[]}"#.to_owned()
            } else if page < 45 {
                let later: Vec<String> = (0..50).map(|i| 3000 - page * 50 - i)
                    .map(|n| format!(r#"{{"id":"msg_{n}","type":"user","time":{{"created":{n}}},"text":"later"}}"#)).collect();
                format!(r#"{{"cursor":{{"next":"{}"}},"data":[{}]}}"#, page + 1, later.join(","))
            } else {
                r#"{"data":[{"id":"msg_first","type":"user","time":{"created":1},"text":"first"}]}"#.to_owned()
            }
        });
        let a = load_activity(&ep, "ses_long", "msg_first", Some("msg_751"), "/r").unwrap();
        assert_eq!(a.steps.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["first"]);
    }

    /// Parallel calls can be created in the same millisecond. Only their IDs tell them apart.
    #[test]
    fn calls_made_at_once_keep_their_own_edits() {
        let (ep, _) = serve(|path| match path {
            p if p.starts_with("/api/session/ses_t/message") => {
                let edit = |id: &str, file: &str| format!(r#"{{"type":"tool","id":"{id}","name":"edit","state":{{"status":"completed","metadata":{{"files":[{{"file":"{file}","patch":"+x"}}]}}}},"time":{{"created":30}}}}"#);
                format!(r#"{{"data":[{{"id":"msg_a","type":"assistant","time":{{"created":20}},"content":[{},{}]}},{{"id":"msg_tu","type":"user","time":{{"created":10}},"text":"go"}}]}}"#,
                    edit("call_1", "a.rs"), edit("call_2", "b.rs"))
            }
            _ => r#"{"data":[]}"#.to_owned(),
        });
        let a = load_activity(&ep, "ses_t", "msg_tu", None, "/r").unwrap();
        assert_eq!(a.steps[1].files, ["a.rs"]);
        assert_eq!(a.steps[2].files, ["b.rs"]);
        assert_eq!(a.steps[2].patches.len(), 1);
    }

    #[test]
    fn one_file_under_several_spellings_is_one_file() {
        let (ep, _) = serve(|path| match path {
            p if p.starts_with("/api/session/ses_s/message") => {
                let write = |at: u32, file: &str, text: &str, done: &str| format!(r#"{{"type":"tool","id":"call_{at}","name":"write","state":{{"status":"completed","input":{{"path":"{file}","content":"{text}\n"}},"content":[{{"text":"{done} file"}}]}},"time":{{"created":{at}}}}}"#);
                format!(r#"{{"data":[{{"id":"msg_a","type":"assistant","time":{{"created":20}},"content":[{},{},{}]}},{{"id":"msg_su","type":"user","time":{{"created":10}},"text":"go"}}]}}"#,
                    write(30, "src/a.rs", "one", "Created"), write(40, "./src/a.rs", "two", "Wrote"), write(50, "/r/lib/../src/./a.rs", "three", "Wrote"))
            }
            _ => r#"{"data":[]}"#.to_owned(),
        });
        let a = load_activity(&ep, "ses_s", "msg_su", None, "/r").unwrap();
        for step in &a.steps[1..] {
            assert_eq!(step.files, ["src/a.rs"]);
        }
        let saved: Vec<_> = a.saved.iter().map(|(c, _)| (c.file.as_str(), c.status, c.truncated)).collect();
        assert_eq!(saved, [("src/a.rs", crate::model::Status::Added, false)], "the overwrites know what they replaced");
    }

    #[cfg(unix)]
    #[test]
    fn a_session_folder_reached_through_a_symlink_is_the_same_folder() {
        let base = std::env::temp_dir().join(format!("open-review-placed-{}", std::process::id()));
        let (real, link) = (base.join("real"), base.join("link"));
        std::fs::create_dir_all(real.join("src")).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let (real, link) = (real.to_str().unwrap(), link.to_str().unwrap());
        // The file itself needn't be there any more.
        for (from, root) in [(link, real), (real, link)] {
            assert_eq!(placed(&format!("{from}/src/gone.rs"), root, root), "src/gone.rs");
        }
        assert_eq!(placed("../other/a.rs", "/r/app", "/r/app"), "/r/other/a.rs");
        assert_eq!(placed(".", "/r", "/r"), ".");
        std::fs::remove_dir_all(base).unwrap();
    }

    /// Turn 1 calls a subagent and goes idle at 25. You send turn 2 at 40, and call it again at 60.
    #[test]
    fn edits_past_the_next_prompt_belong_to_the_call_and_nested_ones_count() {
        let (ep, _) = serve(|path| {
            let call = |id: &str, at: u32| format!(r#"{{"id":"msg_{at}","type":"assistant","time":{{"created":{at}}},"content":[
                {{"type":"tool","name":"subagent","state":{{"status":"completed","metadata":{{"sessionID":"{id}","status":"running"}}}},"time":{{"created":{at}}}}}]}}"#);
            let edit = |file: &str, at: u32| format!(r#"{{"id":"msg_{at}","type":"assistant","time":{{"created":{at}}},"content":[
                {{"type":"tool","name":"edit","state":{{"status":"completed","metadata":{{"files":[{{"file":"{file}","patch":"+x"}}]}}}},"time":{{"created":{at}}}}}]}}"#);
            let info = |parent: &str| format!(r#"{{"data":{{"parentID":"{parent}","location":{{"directory":"/r"}},"time":{{"updated":70}}}}}}"#);
            let user = |id: &str, at: u32| format!(r#"{{"id":"{id}","type":"user","time":{{"created":{at}}},"text":"go"}}"#);
            let page = |newest_first: Vec<String>| format!(r#"{{"data":[{}]}}"#, newest_first.join(","));
            match path {
                p if p.starts_with("/api/session/ses_p2/message") => page(vec![call("ses_c2", 60), user("msg_2", 40),
                    r#"{"id":"msg_i","type":"idle","time":{"created":25}}"#.into(), call("ses_c2", 20), user("msg_1", 10)]),
                p if p.starts_with("/api/session/ses_c2/message") => page(vec![edit("late.rs", 65), edit("/wt/b.rs", 50), call("ses_n2", 23), edit("a.rs", 22)]),
                p if p.starts_with("/api/session/ses_n2/message") => page(vec![edit("nested.rs", 24)]),
                "/api/session/ses_c2" => info("ses_p2"),
                "/api/session/ses_n2" => info("ses_c2"),
                _ => page(vec![]),
            }
        });
        let one = load_activity(&ep, "ses_p2", "msg_1", Some("msg_2"), "/r").unwrap();
        assert_eq!(one.steps[1].files, ["a.rs", "nested.rs", "/wt/b.rs"]);
        let late: Vec<_> = one.saved.iter().map(|(c, late)| (c.file.as_str(), *late)).collect();
        assert_eq!(late, [("a.rs", false), ("nested.rs", false), ("/wt/b.rs", true)], "the turn's diff stopped at 25");
        assert_eq!(one.children.len(), 2);
        let two = load_activity(&ep, "ses_p2", "msg_2", None, "/r").unwrap();
        assert_eq!(two.steps[1].files, ["late.rs"], "the second call owns what follows it");
        assert!(two.saved.iter().all(|(_, late)| !late));
    }

    #[test]
    fn a_script_says_what_it_ran_and_a_background_command_ends_with_its_result() {
        let body = r#"{"data":[
          {"type":"assistant","time":{"created":1},"content":[
            {"type":"tool","name":"execute","state":{"status":"completed","input":{"code":"await tools.shell()"},"metadata":{"toolCalls":[
              {"tool":"shell","status":"completed","input":{"command":"cd /wt\ngit commit -am x","workdir":"/wt"}},
              {"tool":"write","status":"completed","input":{"path":"/wt/a.rs"}},
              {"tool":"read","status":"completed","input":{"path":"/wt/b.rs"}}]}},"time":{"created":1,"ran":1.5,"completed":2}},
            {"type":"tool","name":"execute","state":{"status":"completed","input":{"code":"1"},"metadata":{"toolCalls":[{"tool":"read"},{"tool":"fetch"}]}},"time":{"created":3,"completed":4}},
            {"type":"tool","name":"shell","state":{"status":"completed","input":{"command":"make"},"metadata":{"status":"running","shellID":"sh_1"}},"time":{"created":5,"completed":6}}
          ]},
          {"id":"msg_s","type":"synthetic","metadata":{"source":"shell","jobID":"sh_1"},"time":{"created":60}}
        ]}"#;
        let msgs = parse_page(body).unwrap().0;
        let steps = build(&msgs, "", None, "/r").steps;
        assert_eq!(steps.iter().map(|s| (s.kind, s.title.as_str())).collect::<Vec<_>>(),
            [(Kind::Run, "git commit -am x"), (Kind::Other, "Used read, fetch"), (Kind::Run, "make")]);
        assert_eq!(steps[0].command, "cd /wt\ngit commit -am x");
        let calls = work_in(&msgs, &job_ends(&msgs), "ses_1", true, "/r", "/r").shells;
        let seen: Vec<_> = calls.iter().map(|c| (c.dir.to_str().unwrap().trim_end_matches('/'), c.command.as_str(), c.end)).collect();
        assert_eq!((calls[0].start, calls[0].ran), (1.0, 1.5));
        assert_eq!(seen, [("/r", "await tools.shell()", 2.0), ("/wt", "cd /wt\ngit commit -am x", 2.0), ("/r", "write /wt/a.rs", 2.0), ("/r", "1", 4.0), ("/r", "make", 60.0)]);
    }

    #[test]
    fn recorded_edits_get_their_indentation_back() {
        let patch = "Index: a\n===\n--- a\n+++ a\n@@ -3,3 +3,4 @@\n if x {\n-    old();\n+    new();\n+\n }\n";
        let given = ["        if x {", "            old();", "            new();", "", "        }", "}"];
        assert_eq!(reindented(patch, &given).unwrap(),
            "Index: a\n===\n--- a\n+++ a\n@@ -3,3 +3,4 @@\n         if x {\n-            old();\n+            new();\n+\n         }\n");
        assert!(reindented(patch, &["if x {", "    old();", "}"]).is_none(), "nothing was cut");
        assert!(reindented(patch, &["o"]).is_none(), "nothing to go by");
    }

    #[test]
    fn a_write_shows_the_text_it_was_given() {
        let body = r#"{"data":[{"type":"assistant","content":[
          {"type":"tool","name":"write","state":{"status":"completed","input":{"path":"/r/new.rs","content":"a\nb\n"},"content":[{"type":"text","text":"Created file successfully: /r/new.rs"}]}},
          {"type":"tool","name":"write","state":{"status":"completed","input":{"path":"/r/old.rs","content":"c"},"content":[{"type":"text","text":"Wrote file successfully: /r/old.rs"}]}},
          {"type":"tool","name":"write","state":{"status":"error","input":{"path":"/r/no.rs","content":"d"}}}
        ]}]}"#;
        let a = build(&parse_page(body).unwrap().0, "", None, "/r");
        let new = &a.steps[0].patches[0];
        assert_eq!((new.file.as_str(), new.additions, new.status, new.truncated), ("new.rs", 2, crate::model::Status::Added, false));
        assert!(new.patch.ends_with("@@ -0,0 +1,2 @@\n+a\n+b\n"), "{}", new.patch);
        let old = &a.steps[1].patches[0];
        assert!(old.truncated && old.status == crate::model::Status::Modified, "what it replaced isn't recorded");
        assert!(old.patch.ends_with("+c\n\\ No newline at end of file\n"), "{}", old.patch);
        assert!(a.steps[2].patches.is_empty());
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
