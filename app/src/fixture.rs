//! Made-up sessions for snapshots and tests, so captures never show real work.

use crate::activity::{Activity, Kind, ResultPreview, Status as Step, made_up};
use crate::model::{Change, Session, Status, Turn};
use crate::state::{Conn, DiffKey, Source, State};

const MIN: f64 = 60_000.0;

fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}

fn session(id: &str, title: &str, dir: &str, mins_ago: f64, busy: bool) -> Session {
    Session { id: id.into(), title: title.into(), directory: dir.into(), root: dir.into(), workspace: None, updated: now() - mins_ago * MIN, idle: 0.0, busy }
}

fn change(file: &str, status: Status, patch: String) -> Change {
    let additions = patch.lines().filter(|l| l.starts_with('+') && !l.starts_with("+++")).count() as u32;
    let deletions = patch.lines().filter(|l| l.starts_with('-') && !l.starts_with("---")).count() as u32;
    Change { file: file.into(), patch: patch.into(), additions, deletions, status, truncated: false }
}

fn backoff_patch() -> String {
    "--- a/src/net/backoff.rs\n+++ b/src/net/backoff.rs\n@@ -1,53 +1,55 @@\n use std::time::Duration;\n \n-/// How long to wait before trying a request again.\n+/// How long to wait before trying again, with jitter so clients spread out.\n pub struct Backoff {\n     base: Duration,\n     max: Duration,\n     attempt: u32,\n+    jitter: f32,\n }\n \n impl Backoff {\n     pub fn new(base: Duration, max: Duration) -> Backoff {\n-        Backoff { base, max, attempt: 0 }\n+        Backoff { base, max, attempt: 0, jitter: 0.2 }\n     }\n \n-    /// The wait before the next attempt.\n-    pub fn next(&mut self) -> Duration {\n-        let wait = self.base * 2u32.pow(self.attempt);\n+    /// The wait before the next attempt, give or take `jitter` of it.\n+    pub fn next(&mut self, roll: f32) -> Duration {\n+        let wait = self.base.saturating_mul(2u32.saturating_pow(self.attempt));\n         self.attempt += 1;\n-        wait.min(self.max)\n+        wait.min(self.max).mul_f32(1.0 + self.jitter * (roll * 2.0 - 1.0))\n     }\n \n     pub fn reset(&mut self) {\n         self.attempt = 0;\n     }\n }\n \n impl Default for Backoff {\n     fn default() -> Backoff {\n         Backoff::new(Duration::from_millis(100), Duration::from_secs(5))\n     }\n }\n \n #[cfg(test)]\n mod tests {\n     use super::*;\n \n     #[test]\n     fn grows_then_caps() {\n         let mut b = Backoff::default();\n         let first = b.next(0.5);\n         let second = b.next(0.5);\n         assert!(second > first);\n         for _ in 0..20 {\n             b.next(0.5);\n         }\n         assert!(b.next(0.5) <= Duration::from_secs(5));\n     }\n \n     #[test]\n     fn reset_starts_over() {\n         let mut b = Backoff::default();\n         b.next(0.5);\n         b.reset();\n         assert_eq!(b.next(0.5), Backoff::default().next(0.5));\n     }\n }\n".into()
}

fn fetch_patch() -> String {
    "--- a/web/fetch.ts\n+++ b/web/fetch.ts\n@@ -1,9 +1,12 @@\n-export async function fetchWithRetry(url: string, tries = 3): Promise<Response> {\n+import { Backoff } from \"./backoff\"\n+\n+export async function fetchWithRetry(url: string, tries = 5): Promise<Response> {\n+  const backoff = new Backoff(100, 5_000)\n   for (let i = 0; i < tries; i++) {\n     const res = await fetch(url)\n     if (res.ok) return res\n-    await sleep(250)\n+    await sleep(backoff.next(Math.random()))\n   }\n   throw new Error(`${url} failed ${tries} times`)\n }\n".into()
}

fn config_patch() -> String {
    "--- a/config/retry.toml\n+++ b/config/retry.toml\n@@ -1,3 +1,4 @@\n [retry]\n-attempts = 3\n+attempts = 5\n+jitter = 0.2\n base_ms = 100\n".into()
}

fn legacy_patch() -> String {
    "--- a/config/legacy.toml\n+++ /dev/null\n@@ -1,3 +0,0 @@\n-[retry]\n-legacy = true\n-delay_ms = 250\n".into()
}

fn doc_patch() -> String {
    "--- /dev/null\n+++ b/docs/retry.md\n@@ -0,0 +1,4 @@\n+# Retry backoff\n+\n+Waits double from `base_ms` up to `max_ms`,\n+then spread by `jitter`.\n".into()
}

/// The demo: a running session on its third turn, five files changed.
pub fn demo(s: &mut State) {
    s.conn = Conn::Demo;
    s.sessions = vec![
        session("ses_demo1", "Add jitter to retry backoff", "/work/acme-api", 1.0, true),
        session("ses_demo2", "Fix flaky login test", "/work/acme-api", 42.0, false),
        session("ses_demo3", "Bump dependencies", "/work/acme-api", 300.0, false),
        session("ses_demo4", "Dark mode for settings", "/work/acme-web", 75.0, false),
        session("ses_demo5", "Explain the cache layer", "/work/acme-web", 2.0 * 1440.0, false),
        session("ses_demo6", "Draft release notes", "/work/docs-site", 9.0 * 1440.0, false),
    ];
    s.session = Some("ses_demo1".into());
    s.turns = vec![
        Turn { id: "msg_t1".into(), created: now() - 30.0 * MIN, prompt: "Find where we retry failed requests".into() },
        Turn { id: "msg_t2".into(), created: now() - 18.0 * MIN, prompt: "Add exponential backoff with jitter".into() },
        Turn { id: "msg_t3".into(), created: now() - 4.0 * MIN, prompt: "Use it in fetchWithRetry and document it".into() },
    ];
    s.turns_for = s.session.clone();
    s.source = Source::Turns(2, 2);
    s.anchor = 2;
    let changes = vec![
        change("config/legacy.toml", Status::Deleted, legacy_patch()),
        change("config/retry.toml", Status::Modified, config_patch()),
        change("docs/retry.md", Status::Added, doc_patch()),
        change("src/net/backoff.rs", Status::Modified, backoff_patch()),
        change("web/fetch.ts", Status::Modified, fetch_patch()),
    ];
    let key = DiffKey::Turns { session: "ses_demo1".into(), from: "msg_t3".into(), to: "msg_t3".into() };
    s.show_changes(key, changes);
    s.show_activity(turn_three(Ending::Running));
}

enum Ending {
    Running,
    Failed,
    Fixed,
}

const TEST_RUN: &str = "running 8 tests\ntest retry::starts_at_base ... ok\ntest retry::doubles_delay ... ok\ntest retry::applies_positive_jitter ... ok\ntest retry::applies_negative_jitter ... ok\ntest retry::resets_attempts ... ok\ntest retry::clamps_roll ... ok\ntest retry::stops_at_limit ... ok\n";

/// Turn 3's timeline: read, edit three files, test; then (maybe) a failed test and a fix.
fn turn_three(ending: Ending) -> Activity {
    let start = now() - 51_000.0;
    let at = |secs: f64| start + secs * 1000.0;
    let mut steps = vec![
        made_up(Kind::Prompt, "Use it in fetchWithRetry and document it", "", Step::Done, at(0.0), &[]),
        made_up(Kind::Read, "Read 4 files", "src/net/  ·  web/  ·  config/", Step::Done, at(3.0), &["src/net/backoff.rs", "web/fetch.ts", "config/retry.toml", "config/legacy.toml"]),
        made_up(Kind::Edit, "Edited 3 files", "config/  ·  docs/", Step::Done, at(12.0), &["config/legacy.toml", "config/retry.toml", "docs/retry.md"]),
        made_up(Kind::Edit, "Edited backoff.rs", "src/net/", Step::Done, at(18.0), &["src/net/backoff.rs"]),
        made_up(Kind::Edit, "Edited fetch.ts", "web/", Step::Done, at(31.0), &["web/fetch.ts"]),
        made_up(Kind::Run, "cargo test retry", "", Step::Running, at(39.0), &[]),
    ];
    steps[1].previews = steps[1].files.iter().zip([
        "pub fn delay(attempt: u32, base_ms: u64, max_ms: u64) -> u64 {\n    let factor = 1 << attempt.min(16);\n    (base_ms * factor).min(max_ms)\n}",
        "export async function fetchWithRetry(url: string) {\n  return fetch(url);\n}",
        "[retry]\nattempts = 3\nbase_ms = 100",
        "[retry]\nenabled = true\nmax_ms = 250",
    ]).map(|(path, text)| ResultPreview { input: path.clone(), range: "From line 12".into(), text: text.into() }).collect();
    steps[2].patches = vec![
        change("config/legacy.toml", Status::Deleted, legacy_patch()),
        change("config/retry.toml", Status::Modified, config_patch()),
        change("docs/retry.md", Status::Added, doc_patch()),
    ];
    let mut a = Activity {
        agent: "build".into(),
        model: "opus".into(),
        start,
        said: "I’ll stagger retries so clients don’t all reconnect at once.".into(),
        ..Activity::default()
    };
    let run = steps.len() - 1;
    steps[run].output = "   Compiling acme-api v0.4.0\n    Finished test target in 6.1s\n".to_owned() + &TEST_RUN[..TEST_RUN.len() / 2];
    if matches!(ending, Ending::Failed | Ending::Fixed) {
        steps[run].status = Step::Failed;
        steps[run].end = Some(at(55.0));
        steps[run].exit = Some(101);
        steps[run].detail = "exit 101".into();
        steps[run].output = format!("{TEST_RUN}test retry::respects_max_delay ... \x1b[31mFAILED\x1b[0m\n\nfailures:\n\n---- retry::respects_max_delay stdout ----\nthread 'retry::respects_max_delay' panicked at tests/retry.rs:42:5:\nassertion failed: delay <= Duration::from_secs(5)\n  left: 6000ms\n right: 5000ms\n\ntest result: \x1b[31mFAILED\x1b[0m. 7 passed; 1 failed; 0 ignored\n");
        a.end = Some(at(56.0));
        a.said = "One test fails: jitter can push the delay past the 5 s cap.".into();
    }
    if matches!(ending, Ending::Fixed) {
        steps.push(made_up(Kind::Edit, "Edited backoff.rs", "src/net/", Step::Done, at(58.0), &["src/net/backoff.rs"]));
        let mut rerun = made_up(Kind::Run, "cargo test retry", "", Step::Done, at(66.0), &[]);
        rerun.end = Some(at(73.0));
        rerun.exit = Some(0);
        rerun.output = format!("{TEST_RUN}test retry::respects_max_delay ... ok\n\ntest result: ok. 8 passed; 0 failed; 0 ignored\n");
        steps.push(rerun);
        a.end = Some(at(74.0));
        a.said = "I capped the delay **after adding jitter** in `src/net/backoff.rs`.\n\nAll **8 retry tests** pass, including `respects_max_delay`.".into();
    }
    a.steps = steps;
    a
}

/// The demo after its test run failed, with the output open.
pub fn failed(s: &mut State) {
    demo(s);
    s.sessions[0].busy = false;
    s.show_activity(turn_three(Ending::Failed));
    s.toggle_output();
}

/// The demo after the agent fixed the failure and the tests passed.
pub fn done(s: &mut State) {
    demo(s);
    s.sessions[0].busy = false;
    s.show_activity(turn_three(Ending::Fixed));
}

pub fn git(s: &mut State) {
    demo(s);
    s.toggle_pin();
    s.sessions[0].busy = false;
    let mut a = turn_three(Ending::Fixed);
    let mut check = made_up(Kind::Run, "git diff -- config/retry.toml", "", Step::Done, a.start + 74_000.0, &[]);
    check.command = "cd /work/acme-api && git diff -- config/retry.toml".into();
    check.exit = Some(0);
    check.output = format!("diff --git a/config/retry.toml b/config/retry.toml\n{}", config_patch());
    a.end = check.end;
    a.steps.push(check);
    a.said = "I checked `config/retry.toml` with `git diff`.".into();
    s.show_activity(a);
    s.toggle_output();
}

/// The demo with Changes as an outline: each file's changed symbols under it. Here the agent
/// also removed `Backoff::reset`, so every kind of row shows: body, new signature, removal.
pub fn demo_symbols(s: &mut State) {
    demo(s);
    let removed = backoff_patch()
        .replace("+1,24 @@", "+1,21 @@")
        .replace("     pub fn reset(&mut self) {\n         self.attempt = 0;\n     }\n", "-    pub fn reset(&mut self) {\n-        self.attempt = 0;\n-    }\n");
    let changes = s.changes.iter().map(|c| if c.file == "src/net/backoff.rs" { change(&c.file, c.status, removed.clone()) } else { c.clone() }).collect();
    let key = DiffKey::Turns { session: "ses_demo1".into(), from: "msg_t3".into(), to: "msg_t3".into() };
    s.show_changes(key, changes);
    s.symbol_map = true;
}

/// A new 365-line Rust file with seven new types and functions, as an agent writes a probe.
fn probe_patch() -> String {
    let decls: &[(u32, &str)] = &[
        (18, "pub struct Launch {"),
        (36, "}"),
        (37, "impl Launch {"),
        (38, "    pub fn new(bin: &str) -> Launch {"),
        (50, "    }"),
        (51, "}"),
        (52, ""),
        (53, "pub struct Running {"),
        (58, "}"),
        (59, "impl Running {"),
        (60, "    pub fn stop(self) {"),
        (64, "    }"),
        (65, "}"),
        (66, ""),
        (67, "pub fn start(launch: &Launch) -> Running {"),
        (105, "}"),
        (106, "pub fn read_receipt(path: &str) -> Option<String> {"),
        (113, "}"),
        (114, "pub fn launch(bin: &str) -> Running {"),
        (365, "}"),
    ];
    let mut patch = String::from("--- /dev/null\n+++ b/crates/rune-bench/src/probe.rs\n@@ -0,0 +1,365 @@\n");
    let mut inside = "";
    for n in 1..=365u32 {
        let line = match decls.iter().find(|d| d.0 == n) {
            Some(&(_, code)) => {
                inside = match code {
                    c if c.starts_with("pub struct") || c.starts_with("impl") => "    ",
                    c if c.starts_with("    pub fn") => "        ",
                    c if c.starts_with("pub fn") => "    ",
                    "    }" => "    ",
                    _ => "",
                };
                code.to_owned()
            }
            None if n < 18 => format!("// Probe setup, line {n}."),
            None if inside.is_empty() => String::new(),
            None => format!("{inside}let step_{n} = {n};"),
        };
        patch.push('+');
        patch.push_str(&line);
        patch.push('\n');
    }
    patch
}

/// A new file with seven new symbols, the outline on: the case where `Added` would repeat.
pub fn new_file(s: &mut State) {
    demo(s);
    let key = DiffKey::Turns { session: "ses_demo1".into(), from: "msg_t3".into(), to: "msg_t3".into() };
    s.show_changes(key, vec![change("crates/rune-bench/src/probe.rs", Status::Added, probe_patch())]);
    s.symbol_map = true;
}

/// The demo with two turns selected as a range and one file viewed.
pub fn demo_range(s: &mut State) {
    demo(s);
    s.source = Source::Turns(1, 2);
    s.anchor = 1;
    let key = DiffKey::Turns { session: "ses_demo1".into(), from: "msg_t2".into(), to: "msg_t3".into() };
    let changes = s.changes.clone();
    s.show_changes(key, changes);
    s.mark_viewed_quietly(0);
    let mut both = turn_three(Ending::Running);
    both.steps.insert(0, made_up(Kind::Edit, "Edited backoff.rs", "src/net/", Step::Done, both.start - 14.0 * 60_000.0, &["src/net/backoff.rs"]));
    both.steps.insert(0, made_up(Kind::Prompt, "Add exponential backoff with jitter", "", Step::Done, both.start - 15.0 * 60_000.0, &[]));
    both.start -= 15.0 * 60_000.0;
    s.show_activity(both);
}

/// The demo as a finished change whose files use each other, for the Map (press `m`).
pub fn linked(s: &mut State) {
    done(s);
    let changes = vec![
        change("config/retry.toml", Status::Modified, r##"--- a/config/retry.toml
+++ b/config/retry.toml
@@ -1,3 +1,4 @@
 [retry]
-attempts = 3
+attempts = 5
+jitter = 0.2
 base_ms = 100
"##.into()),
        change("docs/retry.md", Status::Added, r##"--- /dev/null
+++ b/docs/retry.md
@@ -0,0 +1,3 @@
+# Retry backoff
+
+Waits double up to `max_ms`, then spread by `jitter`.
"##.into()),
        change("src/api/orders.rs", Status::Modified, r##"--- a/src/api/orders.rs
+++ b/src/api/orders.rs
@@ -1,12 +1,12 @@
 use crate::net::client::Client;
 
 pub async fn create_order(client: &Client, order: Order) -> Result<Receipt, ApiError> {
     order.validate()?;
-    let reply = client.send_once(order.request()).await?;
+    let reply = client.send_with_retry(order.request(), Retry::Safe).await?;
     Receipt::read(reply)
 }
 
 pub async fn cancel_order(client: &Client, id: OrderId) -> Result<(), ApiError> {
-    client.send_once(id.cancel_request()).await?;
+    client.send_with_retry(id.cancel_request(), Retry::Never).await?;
     Ok(())
 }
"##.into()),
        change("src/api/webhooks.rs", Status::Modified, r##"--- a/src/api/webhooks.rs
+++ b/src/api/webhooks.rs
@@ -1,14 +1,12 @@
 use crate::net::client::Client;
 
 pub async fn deliver(client: &Client, hook: &Webhook) -> Result<(), ApiError> {
-    while client.send_once(hook.request()).await.is_err() {
-        sleep_fixed(250).await;
-    }
+    client.send_with_retry(hook.request(), Retry::Safe).await?;
     Ok(())
 }
 
 pub async fn deliver_all(client: &Client, hooks: &[Webhook]) {
     for hook in hooks {
         deliver(client, hook).await.log_error();
     }
 }
"##.into()),
        change("src/net/backoff.rs", Status::Modified, r##"--- a/src/net/backoff.rs
+++ b/src/net/backoff.rs
@@ -1,19 +1,36 @@
 use std::time::Duration;
 
 pub struct Backoff {
     base: Duration,
     max: Duration,
     attempt: u32,
+    jitter: f32,
 }
 
 impl Backoff {
-    pub fn wait_time(&mut self) -> Duration {
-        let wait = self.base * 2u32.pow(self.attempt);
+    pub fn wait_time(&mut self, roll: f32) -> Duration {
+        let wait = self.base.saturating_mul(2u32.saturating_pow(self.attempt));
         self.attempt += 1;
-        wait.min(self.max)
+        spread(wait, self.jitter, roll).min(self.max)
     }
 
     pub fn reset(&mut self) {
         self.attempt = 0;
     }
 }
+
+/// Moves `wait` up or down by up to `jitter` of itself.
+fn spread(wait: Duration, jitter: f32, roll: f32) -> Duration {
+    wait.mul_f32(1.0 + jitter * (roll * 2.0 - 1.0))
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn doubles() { assert_eq!(spread(SECOND * 2, 0.0, 0.5), SECOND * 2); }
+
+    #[test]
+    fn stays_under_the_cap() { assert!(capped().wait_time(1.0) <= CAP); }
+}
"##.into()),
        change("src/net/budget.rs", Status::Added, r##"--- /dev/null
+++ b/src/net/budget.rs
@@ -0,0 +1,12 @@
+/// Stops retries from piling up when the server is down.
+pub struct RetryBudget {
+    left: u32,
+}
+
+impl RetryBudget {
+    pub fn try_spend(&mut self) -> bool {
+        if self.left == 0 { return false }
+        self.left -= 1;
+        true
+    }
+}
"##.into()),
        change("src/net/client.rs", Status::Modified, r##"--- a/src/net/client.rs
+++ b/src/net/client.rs
@@ -1,11 +1,24 @@
 use super::backoff::Backoff;
+use super::budget::RetryBudget;
 
 pub struct Client {
     http: Http,
+    budget: RetryBudget,
 }
 
+#[derive(Clone, Copy)]
+pub enum Retry { Safe, Never }
+
 impl Client {
-    pub async fn send_once(&self, request: Request) -> Result<Reply, NetError> {
-        self.http.call(request).await
-    }
+    /// Sends `request`, and tries again after temporary errors while the budget lasts.
+    /// Pass `Retry::Never` when sending twice would do harm.
+    pub async fn send_with_retry(&mut self, request: Request, retry: Retry) -> Result<Reply, NetError> {
+        let mut backoff = Backoff::default();
+        loop {
+            match self.http.call(&request).await {
+                Err(e) if e.is_temporary() && self.budget.try_spend() => pause(backoff.wait_time(roll())).await,
+                done => return done,
+            }
+        }
+    }
 }
"##.into()),
        change("src/net/legacy.rs", Status::Deleted, r##"--- a/src/net/legacy.rs
+++ /dev/null
@@ -1,3 +0,0 @@
-pub async fn sleep_fixed(ms: u64) {
-    timer(Duration::from_millis(ms)).await
-}
"##.into()),
    ];
    show(s, changes);
}

/// A change too big for one canvas: 60 files in ten folders, for the Map's list.
pub fn linked_large(s: &mut State) {
    done(s);
    let changes = (0..60).map(|i| {
        let calls = if i % 3 == 0 { format!("load_{}(id)", (i + 7) % 60) } else { "id".to_owned() };
        let path = format!("src/service_{:02}/handler_{i:02}.rs", i / 6);
        let patch = format!("--- a/{path}\n+++ b/{path}\n@@ -1,3 +1,4 @@\n-pub fn load_{i}(id: u32) -> u32 {{\n-    id\n+pub fn load_{i}(id: u64) -> u64 {{\n+    let id = {calls};\n+    id + {i}\n }}\n");
        change(&path, Status::Modified, patch)
    }).collect();
    show(s, changes);
}

/// A large change of every kind: code of all sizes, a lockfile, docs, an image, a removed file and
/// one OpenCode cut short, for the Map's overview.
pub fn mixed_large(s: &mut State) {
    linked(s);
    let mut changes = s.changes.clone();
    let body = |sign: char, n: usize| (0..n).map(|i| format!("{sign}    let step_{i} = {i};\n")).collect::<String>();
    for (i, name) in ["login", "logout", "session", "token", "invoice", "refund", "ledger", "tax", "search", "index", "rank", "query"].iter().enumerate() {
        let path = format!("src/{}/{name}.rs", ["auth", "billing", "search"][i / 4]);
        let (add, del) = (body('+', (i * 37 + 5) % 160), body('-', (i * 23 + 2) % 50));
        let patch = format!("--- a/{path}\n+++ b/{path}\n@@ -1,{} +1,{} @@\n pub fn run_{name}(id: u32) {{\n{del}{add} }}\n", 2 + (i * 23 + 2) % 50, 2 + (i * 37 + 5) % 160);
        changes.push(change(&path, Status::Modified, patch));
    }
    let lock: String = (0..900).map(|i| format!("+checksum = \"{i:08}\"\n")).collect();
    changes.push(change("Cargo.lock", Status::Modified, format!("--- a/Cargo.lock\n+++ b/Cargo.lock\n@@ -1 +1,901 @@\n version = 4\n{lock}")));
    for name in ["install", "upgrade", "billing", "search"] {
        changes.push(change(&format!("docs/{name}.md"), Status::Added, format!("--- /dev/null\n+++ b/docs/{name}.md\n@@ -0,0 +1 @@\n+# How to {name}\n")));
    }
    changes.push(change("docs/overview.png", Status::Modified, String::new()));
    if let Some(cut) = changes.iter_mut().find(|c| c.file.ends_with("ledger.rs")) {
        cut.truncated = true;
    }
    show(s, changes);
}

fn show(s: &mut State, changes: Vec<Change>) {
    if let Some(key) = s.diff_key() {
        s.show_changes(key, changes);
    }
}

/// No OpenCode running.
pub fn offline(s: &mut State) {
    s.conn = Conn::Down("OpenCode is not running".into());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::symbols::Delta;
    use crate::viewed::Viewed;

    fn outline(s: &State, file: usize) -> Vec<(u32, bool, &str, Delta)> {
        s.symbols[file].iter().map(|c| (c.line, c.old_side, c.name.as_str(), c.delta)).collect()
    }

    #[test]
    fn the_new_file_scene_has_the_owners_seven_symbols() {
        let mut s = State::new(Viewed::in_memory());
        new_file(&mut s);
        assert_eq!((s.changes.len(), s.changes[0].additions), (1, 365));
        let added = |line, name| (line, false, name, Delta::Added);
        assert_eq!(
            outline(&s, 0),
            [
                added(18, "Launch"),
                added(38, "Launch::new"),
                added(53, "Running"),
                added(60, "Running::stop"),
                added(67, "start"),
                added(106, "read_receipt"),
                added(114, "launch"),
            ]
        );
    }

    #[test]
    fn the_symbols_scene_shows_a_body_change_a_new_signature_and_a_removal() {
        let mut s = State::new(Viewed::in_memory());
        demo_symbols(&mut s);
        let backoff = s.changes.iter().position(|c| c.file == "src/net/backoff.rs").unwrap();
        assert_eq!(
            outline(&s, backoff),
            [
                (4, false, "Backoff", Delta::Body),
                (12, false, "Backoff::new", Delta::Body),
                (17, false, "Backoff::next", Delta::Signature),
                (22, true, "Backoff::reset", Delta::Removed),
            ]
        );
        assert!(s.symbol_map);
    }
}
