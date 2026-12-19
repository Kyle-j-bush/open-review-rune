// SPDX-License-Identifier: Apache-2.0

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::Duration;

use opencode_code_view::{DiffDocState, DiffViewer, ExpandMode};
use opencode_kernel::Slot;
use opencode_kit::model::{Message, Part, ToolStatus, Transcript};
use opencode_kit::servers::ServerKey;
use opencode_ui::focus::FocusExt;
use opencode_ui::palette::{Pal, kit};
use opencode_ui::widgets::{BODY, BODY_MED, button};
use rune::{El, Tx, col, row, spacer, text};
use rune_kit::ButtonVariant;
use rune_kit::diff::{DiffMode, parse};
use session_view::turn_diff::TurnDiffFile;

use crate::App;
use crate::panels::PanelViewCtx;

pub(super) static REVIEW_RUNE: Slot<State> = Slot::new();
const MAX_PATCH: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Turns,
    Commits,
    Changes,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Scope {
    server: ServerKey,
    session: String,
    directory: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Input {
    Turn {
        prompt: String,
        step: Option<(String, bool)>,
    },
    Commit(String),
}

#[derive(Default)]
enum ReadState<T> {
    #[default]
    Empty,
    Loading,
    Ready(T),
    Failed(String),
}

struct Commit {
    id: String,
    subject: String,
}

#[derive(Default)]
pub(super) struct State {
    scope: Option<Scope>,
    mode: Mode,
    prompt: Option<String>,
    history: ReadState<Vec<Commit>>,
    commit: usize,
    input: Option<Input>,
    status: ReadState<()>,
    doc: DiffDocState,
    request: u64,
    history_request: u64,
}

impl State {
    fn enter(&mut self, scope: &Scope) {
        if self.scope.as_ref() != Some(scope) {
            *self = Self {
                scope: Some(scope.clone()),
                request: self.request + 1,
                history_request: self.history_request + 1,
                ..Self::default()
            };
        }
    }
}

fn git(directory: &str, args: &[&str], limit: usize) -> Result<String, String> {
    let mut child = Command::new("git")
        .current_dir(directory)
        .args(["--no-pager", "-c", "core.quotePath=false"])
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("Could not start Git: {err}"))?;
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()
        .expect("piped stdout")
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes);
    if read.is_err() || bytes.len() > limit {
        let _ = child.kill();
    }
    let status = child
        .wait()
        .map_err(|err| format!("Could not wait for Git: {err}"))?;
    read.map_err(|err| format!("Could not read Git output: {err}"))?;
    if bytes.len() > limit {
        return Err("Git output is too large for this preview.".into());
    }
    if !status.success() {
        return Err("Git could not read this workspace or revision.".into());
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn local(app: &App, scope: &Scope) -> bool {
    app.live() && scope.server.is_sidecar() && !scope.directory.is_empty()
}

fn matches_scope(app: &App, scope: &Scope) -> bool {
    app.checkout.active_untracked() == &scope.server
        && app
            .session_untracked(&scope.session)
            .is_some_and(|s| s.directory == scope.directory)
}

fn load_history(app: &mut App, scope: Scope) {
    if !local(app, &scope) || !matches_scope(app, &scope) {
        return;
    }
    let state = app.kernel.slots.get_mut(&REVIEW_RUNE);
    if matches!(state.history, ReadState::Loading) {
        return;
    }
    state.history = ReadState::Loading;
    state.commit = 0;
    state.history_request += 1;
    let request = state.history_request;
    app.job_after(Duration::ZERO, move |_| {
        let result = git(
            &scope.directory,
            &["rev-parse", "--is-inside-work-tree"],
            128,
        )
        .and_then(|_| {
            if git(&scope.directory, &["rev-parse", "--verify", "HEAD"], 128).is_err() {
                Ok(Vec::new())
            } else {
                git(
                    &scope.directory,
                    &[
                        "log",
                        "-12",
                        "-z",
                        "--first-parent",
                        "--format=%H%x00%s",
                        "HEAD",
                        "--",
                    ],
                    64 * 1024,
                )
                .map(|output| {
                    let mut fields = output.strip_suffix('\0').unwrap_or(&output).split('\0');
                    let mut commits = Vec::new();
                    while let (Some(id), Some(subject)) = (fields.next(), fields.next()) {
                        if matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit())
                        {
                            commits.push(Commit {
                                id: id.into(),
                                subject: subject.into(),
                            });
                        }
                    }
                    commits
                })
            }
        });
        Box::new(move |app, _| {
            let state = app.kernel.slots.get_mut(&REVIEW_RUNE);
            if state.scope.as_ref() == Some(&scope) && state.history_request == request {
                state.history = match result {
                    Ok(commits) => ReadState::Ready(commits),
                    Err(err) => ReadState::Failed(err),
                };
            }
        })
    });
}

fn read_diff(app: &mut App, scope: Scope, mode: Mode, input: Input, refresh: bool) {
    if !matches_scope(app, &scope) {
        return;
    }
    let state = app.kernel.slots.get_mut(&REVIEW_RUNE);
    state.enter(&scope);
    if state.mode != mode || (state.input.as_ref() == Some(&input) && !refresh) {
        return;
    }
    state.input = Some(input.clone());
    state.status = ReadState::Loading;
    state.request += 1;
    let request = state.request;

    if !app.live() {
        let fixture = &app.fixture_run.fixture;
        let result = if mode == Mode::Turns && fixture["open"].as_str() == Some(&scope.session) {
            serde_json::to_vec(&fixture["diffs"]["turn"])
                .map_err(|err| err.to_string())
                .and_then(|bytes| TurnDiffFile::parse_json_bytes(&bytes))
        } else {
            Err("Turn diffs require a connected OpenCode server.".into())
        };
        let state = app.kernel.slots.get_mut(&REVIEW_RUNE);
        state.status = match result {
            Ok(files) => {
                state.doc = DiffDocState::new(
                    files
                        .iter()
                        .filter_map(TurnDiffFile::patch)
                        .flat_map(parse)
                        .collect(),
                );
                ReadState::Ready(())
            }
            Err(err) => ReadState::Failed(err),
        };
        return;
    }

    app.job_async(move |server| async move {
        let files = match input {
            Input::Turn { prompt, .. } => {
                let path = format!(
                    "/api/session/{}/diff?from={}&context=3",
                    crate::switcher::encode(&scope.session),
                    crate::switcher::encode(&prompt)
                );
                server
                    .get_json_within_with(&path, Duration::from_secs(15), |bytes| {
                        if bytes.len() > MAX_PATCH {
                            return Err("This turn diff is too large for the preview.".into());
                        }
                        let files = TurnDiffFile::parse_json_bytes(bytes)?;
                        Ok(files
                            .iter()
                            .filter_map(TurnDiffFile::patch)
                            .flat_map(parse)
                            .collect::<Vec<_>>())
                    })
                    .await
                    .map_err(|err| err.to_string())
            }
            Input::Commit(id) => git(
                &scope.directory,
                &[
                    "show",
                    "--format=",
                    "--no-color",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-renames",
                    "--diff-merges=first-parent",
                    "--patch",
                    &id,
                    "--",
                ],
                MAX_PATCH,
            )
            .map(|patch| parse(&patch)),
        };
        let result = files.map(|files| {
            DiffDocState::prepared(files, DiffMode::Unified, ExpandMode::Collapse, None, None)
        });
        Box::new(move |app: &mut App, _: &mut Tx| {
            let state = app.kernel.slots.get_mut(&REVIEW_RUNE);
            if state.request != request || state.scope.as_ref() != Some(&scope) {
                return;
            }
            state.status = match result {
                Ok(doc) => {
                    state.doc = doc.into_state();
                    ReadState::Ready(())
                }
                Err(err) => ReadState::Failed(err),
            };
        }) as crate::jobs::Apply
    });
}

// Keep steered prompts in one snapshot range, using the same idle boundaries as OpenCode.
fn recent_turns(transcript: &Transcript) -> Vec<usize> {
    let mut end = transcript.messages.len();
    let marked = transcript.prev_idle_before(end).is_some();
    let mut turns = Vec::new();
    while end != 0 && turns.len() < 12 {
        let Some(last) = transcript.prev_user_at_or_before(end - 1) else {
            break;
        };
        let at = if marked {
            let start = transcript.prev_idle_before(last).map_or(0, |idle| idle + 1);
            transcript.first_user_in(start..last + 1).unwrap_or(last)
        } else {
            last
        };
        turns.push(at);
        end = at;
    }
    turns
}

fn line(p: &Pal, label: impl Into<String>) -> El {
    text(label.into())
        .font(BODY)
        .color(p.muted)
        .truncate()
        .min_w(0.0)
}

fn control(
    p: &Pal,
    label: &str,
    active: bool,
    disabled: bool,
    action: impl Fn(&mut App, &mut Tx) + 'static,
) -> El {
    button(
        label,
        if active {
            ButtonVariant::Neutral
        } else {
            ButtonVariant::Ghost
        },
    )
    .disabled(disabled)
    .on_press(action)
    .build(&kit(p))
    .key(label.to_owned())
    .focus_default(p)
}

pub(crate) fn view(app: &App, p: &Pal, ctx: &PanelViewCtx, original: impl FnOnce() -> El) -> El {
    let scope = Scope {
        server: app.checkout.active_untracked().clone(),
        session: ctx.session_id.to_owned(),
        directory: app
            .session_untracked(ctx.session_id)
            .map_or("", |s| s.directory.as_str())
            .to_owned(),
    };
    let saved = app.kernel.slots.get(&REVIEW_RUNE);
    let state = (saved.scope.as_ref() == Some(&scope)).then_some(saved);
    let mode = state.map_or(Mode::Turns, |s| s.mode);
    let transcript = app.transcripts.get(ctx.session_id);
    let turns = transcript.map(recent_turns).unwrap_or_default();
    let busy = app.session_busy(ctx.session_id);
    let review = app.kernel.slots.get(&super::REVIEW);
    let branch = review
        .session_for(
            ctx.session_id,
            app.live_server_ref().map(|s| s.base.as_str()),
        )
        .and_then(|s| s.branch_current.as_deref())
        .filter(|s| !s.is_empty())
        .unwrap_or("Not reported");
    let mut nav = row().gap(4.0);
    for (target, label) in [
        (Mode::Turns, "Model turns"),
        (Mode::Commits, "Git commits"),
        (Mode::Changes, "Changes"),
    ] {
        let scope = scope.clone();
        nav = nav.child(control(p, label, mode == target, false, move |app, tx| {
            tx.instant();
            let s = app.kernel.slots.get_mut(&REVIEW_RUNE);
            s.enter(&scope);
            s.mode = target;
            if target == Mode::Commits && matches!(s.history, ReadState::Empty) {
                load_history(app, scope.clone());
            }
        }));
    }
    let tail = transcript.map(|t| {
        let messages = &t.messages;
        let floor = turns.first().map_or(messages.len(), |&i| i + 1);
        messages[floor..].iter().rev().filter_map(|m| match m {
            Message::Assistant(step) => Some(step),
            _ => None,
        })
    });
    let step = tail.clone().and_then(|mut steps| steps.next());
    let tool = tail
        .into_iter()
        .flatten()
        .flat_map(|step| step.parts.iter().rev())
        .find_map(|part| match part {
            Part::Tool(tool)
                if !busy || matches!(tool.status, ToolStatus::Running | ToolStatus::Pending) =>
            {
                let title = tool.title();
                Some(if title.trim().is_empty() {
                    tool.name.as_str().to_owned()
                } else {
                    title
                })
            }
            _ => None,
        });
    let activity = match tool {
        Some(tool) if busy => format!("Working · {tool}"),
        None if busy => "Working · awaiting the next step".into(),
        _ if step.is_some_and(|s| s.has_error()) => "Last turn ended with an error".into(),
        Some(tool) => format!("Last turn finished · {tool}"),
        _ if step.is_some() => "Last turn finished".into(),
        _ => "No agent activity yet".into(),
    };
    let head = col()
        .key("review-rune-header")
        .w_full()
        .px(14.0)
        .py(10.0)
        .gap(5.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], p.border)
        .border_layout()
        .child(text("Open Review Rune").font(BODY_MED).color(p.text))
        .child(line(p, format!("Workspace branch: {branch}")))
        .child(line(p, activity.chars().take(160).collect::<String>()))
        .child(nav);
    let panel = col().key("review-rune").w_full().h_full().child(head);
    if mode == Mode::Changes {
        return panel.child(col().grow(1.0).min_h(0.0).child(original()));
    }

    let mut picker = row().px(14.0).py(6.0).center_y().gap(4.0);
    let (input, empty) = match mode {
        Mode::Turns => {
            let prompts = transcript
                .into_iter()
                .flat_map(|t| {
                    turns.iter().filter_map(|&i| match &t.messages[i] {
                        Message::User { id, text } => Some((id, text)),
                        _ => None,
                    })
                })
                .collect::<Vec<_>>();
            let index = state
                .and_then(|s| s.prompt.as_ref())
                .and_then(|id| prompts.iter().position(|p| p.0 == id))
                .unwrap_or(0);
            if let Some((id, prompt)) = prompts.get(index) {
                let prompt = prompt.as_cow();
                let label = if index == 0 && busy {
                    "Current turn"
                } else if index == 0 {
                    "Latest turn"
                } else {
                    "Earlier turn"
                };
                picker = picker.child(
                    line(
                        p,
                        format!("{label} · {}", prompt.chars().take(100).collect::<String>()),
                    )
                    .grow(1.0)
                    .shrink(),
                );
                for (name, next) in [
                    ("Newer", index.checked_sub(1)),
                    ("Older", (index + 1 < prompts.len()).then_some(index + 1)),
                ] {
                    let scope = scope.clone();
                    let id = next.map(|i| (i != 0).then(|| prompts[i].0.clone()));
                    picker = picker.child(control(
                        p,
                        name,
                        false,
                        id.is_none() || !app.live(),
                        move |app, _| {
                            let s = app.kernel.slots.get_mut(&REVIEW_RUNE);
                            s.enter(&scope);
                            if let Some(id) = &id {
                                s.prompt = id.clone();
                            }
                        },
                    ));
                }
                (
                    Some(Input::Turn {
                        prompt: (*id).clone(),
                        step: (index == 0)
                            .then(|| step.map(|s| (s.id.clone(), s.completed.is_some() || !busy)))
                            .flatten(),
                    }),
                    "",
                )
            } else {
                (None, "No recorded model turns yet.")
            }
        }
        Mode::Commits => match state.map(|s| &s.history) {
            Some(ReadState::Ready(commits)) if !commits.is_empty() => {
                let index = saved.commit;
                let commit = &commits[index];
                picker = picker.child(
                    line(p, format!("{} · {}", &commit.id[..8], commit.subject))
                        .grow(1.0)
                        .shrink(),
                );
                for (name, next) in [
                    ("Newer", index.checked_sub(1)),
                    ("Older", (index + 1 < commits.len()).then_some(index + 1)),
                ] {
                    picker =
                        picker.child(control(p, name, false, next.is_none(), move |app, _| {
                            if let Some(next) = next {
                                app.kernel.slots.get_mut(&REVIEW_RUNE).commit = next;
                            }
                        }));
                }
                (Some(Input::Commit(commit.id.clone())), "")
            }
            Some(ReadState::Failed(err)) => (None, err.as_str()),
            Some(ReadState::Ready(_)) => (None, "No Git commits on HEAD."),
            _ if !local(app, &scope) => {
                (None, "Commit review is available for local Git workspaces.")
            }
            _ => (None, "Reading commits…"),
        },
        Mode::Changes => unreachable!(),
    };

    let body = if let Some(input) = input {
        let matching = saved.scope.as_ref() == Some(&scope) && saved.input.as_ref() == Some(&input);
        if !matching && ctx.visible {
            let (scope, input) = (scope.clone(), input.clone());
            app.later(Box::new(move |app, _| {
                read_diff(app, scope, mode, input, false)
            }));
        }
        picker = picker.child(control(p, "Refresh", false, !app.live(), move |app, _| {
            if mode == Mode::Commits {
                load_history(app, scope.clone());
            } else {
                read_diff(app, scope.clone(), mode, input.clone(), true);
            }
        }));
        match (matching, &saved.status) {
            (true, ReadState::Ready(())) if !saved.doc.files().is_empty() => DiffViewer::new(
                format!("review-rune-diff-{}", saved.request),
                |s: &App| &s.kernel.slots.get(&REVIEW_RUNE).doc,
                |s: &mut App| &mut s.kernel.slots.get_mut(&REVIEW_RUNE).doc,
            )
            .build(app, p),
            (true, ReadState::Ready(())) => line(p, "No recorded file changes."),
            (true, ReadState::Failed(err)) => line(p, err),
            _ if !app.live() => line(p, "Turn diffs require a connected OpenCode server."),
            _ => line(p, "Reading file changes…"),
        }
    } else {
        if mode == Mode::Commits && local(app, &scope) {
            picker =
                picker
                    .child(spacer())
                    .child(control(p, "Refresh", false, false, move |app, _| {
                        load_history(app, scope.clone());
                    }));
        }
        line(p, empty)
    };
    panel
        .child(picker)
        .child(col().grow(1.0).min_h(0.0).w_full().child(body))
}
