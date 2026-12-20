//! Made-up sessions for snapshots and tests, so captures never show real work.

use crate::model::{Change, Session, Status, Turn};
use crate::state::{Conn, DiffKey, Source, State};

const MIN: f64 = 60_000.0;

fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}

fn session(id: &str, title: &str, dir: &str, mins_ago: f64, busy: bool) -> Session {
    Session { id: id.into(), title: title.into(), directory: dir.into(), workspace: None, updated: now() - mins_ago * MIN, busy }
}

fn change(file: &str, status: Status, patch: String) -> Change {
    let additions = patch.lines().filter(|l| l.starts_with('+') && !l.starts_with("+++")).count() as u32;
    let deletions = patch.lines().filter(|l| l.starts_with('-') && !l.starts_with("---")).count() as u32;
    Change { file: file.into(), patch: patch.into(), additions, deletions, status, truncated: false }
}

fn backoff_patch() -> String {
    "--- a/src/net/backoff.rs\n+++ b/src/net/backoff.rs\n@@ -1,22 +1,24 @@\n use std::time::Duration;\n \n-/// How long to wait before trying a request again.\n+/// How long to wait before trying again, with jitter so clients spread out.\n pub struct Backoff {\n     base: Duration,\n     max: Duration,\n     attempt: u32,\n+    jitter: f32,\n }\n \n impl Backoff {\n     pub fn new(base: Duration, max: Duration) -> Backoff {\n-        Backoff { base, max, attempt: 0 }\n+        Backoff { base, max, attempt: 0, jitter: 0.2 }\n     }\n \n-    /// The wait before the next attempt.\n-    pub fn next(&mut self) -> Duration {\n-        let wait = self.base * 2u32.pow(self.attempt);\n+    /// The wait before the next attempt, give or take `jitter` of it.\n+    pub fn next(&mut self, roll: f32) -> Duration {\n+        let wait = self.base.saturating_mul(2u32.saturating_pow(self.attempt));\n         self.attempt += 1;\n-        wait.min(self.max)\n+        wait.min(self.max).mul_f32(1.0 + self.jitter * (roll * 2.0 - 1.0))\n     }\n \n     pub fn reset(&mut self) {\n         self.attempt = 0;\n     }\n }\n".into()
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
}

/// No OpenCode running.
pub fn offline(s: &mut State) {
    s.conn = Conn::Down("OpenCode is not running".into());
}
