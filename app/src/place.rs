//! What a reader has done to a diff (scrolled, selected lines, opened folds), kept while a live
//! refresh replaces its files.

use std::ops::Range;

use rune::Tx;
use rune_kit::diff::{DiffLine, DiffRowKind, DiffState, EXPAND_STEP, Expand, LineRange, LineRef, Side};

/// The diff's file header row (the view is built with it).
pub const HEADER_H: f32 = 28.0;
/// How far to look for a line that edits above it moved.
const NEARBY: u32 = 500;
/// The most steps a fold is opened by from one end; past that it's opened whole, as each step
/// lays the diff out again.
const MAX_STEPS: u32 = 10;

/// A line, and its text to find it again by.
#[derive(Clone)]
pub struct Line {
    at: LineRef,
    text: String,
}

impl Line {
    fn of(diff: &DiffState, file: usize, at: LineRef) -> Option<Line> {
        Some(Line { at, text: diff.line_text(file, at)?.to_owned() })
    }

    /// Where the line is in `file` now: the same number if it still reads the same, else the
    /// nearest line that does.
    pub fn find(&self, diff: &DiffState, file: usize) -> Option<LineRef> {
        (0..=NEARBY).flat_map(|d| [self.at.line.checked_sub(d), self.at.line.checked_add(d)])
            .flatten()
            .map(|line| LineRef::new(self.at.side, line))
            .find(|&at| diff.line_text(file, at) == Some(self.text.as_str()))
    }
}

/// The file under the header, and its lines on screen from there down, each with how far it was
/// below the top of the view (none: the file's header was at the top).
pub type Top = (usize, Vec<(f32, Line)>);

/// File numbers here are those of the diff it was taken from. Taking it costs what's on screen
/// and what was opened, not the length of the diff.
pub struct Place {
    pub top: Option<Top>,
    selection: Option<(usize, Line, Line)>,
    /// Per file with folds opened by hand, the old-side lines shown from its unchanged ranges.
    opened: Vec<(usize, Vec<Range<u32>>)>,
}

impl Place {
    /// `opened` are the files whose folds the reader opened. `last` is where the reader was
    /// put by the previous refresh, for when the list hasn't said since which rows show.
    pub fn of(diff: &DiffState, opened: impl Iterator<Item = usize>, last: Option<Top>) -> Place {
        Place {
            top: if diff.visible_rows().is_empty() { last } else { top(diff) },
            selection: diff.selection().and_then(|s| {
                Some((s.file, Line::of(diff, s.file, s.start)?, Line::of(diff, s.file, s.end)?))
            }),
            opened: opened.map(|file| {
                let runs = gaps(diff, file).into_iter().enumerate()
                    .flat_map(|(gap, (lines, _))| open_runs(diff, file, gap, lines))
                    .filter(|run| !run.is_empty())
                    .collect();
                (file, runs)
            }).collect(),
        }
    }

    /// Opens the folds and selects the lines again in the new files. `now` gives a file's new
    /// number.
    pub fn restore(&self, diff: &mut DiffState, now: impl Fn(usize) -> Option<usize>) {
        for (file, runs) in &self.opened {
            let Some(file) = now(*file) else { continue };
            let gaps = gaps(diff, file);
            for (i, (gap, _)) in gaps.iter().enumerate() {
                for run in runs {
                    let run = run.start.max(gap.start)..run.end.min(gap.end);
                    if run.is_empty() {
                        continue;
                    }
                    // Folds only open from their ends: take the nearer one. The range after the
                    // last hunk only opens from the top.
                    let down = (run.end - gap.start, Expand::Down);
                    let up = (gap.end - run.start, Expand::Up);
                    let (lines, how) = if i + 1 < gaps.len() && up.0 < down.0 { up } else { down };
                    let steps = lines.div_ceil(EXPAND_STEP);
                    if run == *gap || steps > MAX_STEPS {
                        diff.expand(file, i, Expand::All);
                    } else {
                        // Ranges at both ends of a fold each count from their own end.
                        for _ in 0..steps {
                            diff.expand(file, i, how);
                        }
                    }
                }
            }
        }
        if let Some((file, start, end)) = &self.selection
            && let Some(file) = now(*file)
            && let (Some(start), Some(end)) = (start.find(diff, file), end.find(diff, file))
        {
            diff.set_selection(Some(LineRange { file, start, end }));
        }
    }

}

/// Scrolls the line that was at the top back to where it was, `nudge` points further down the
/// view, or its file's header there if the line is gone.
pub fn scroll(diff: &mut DiffState, (file, lines): &Top, nudge: f32, tx: &mut Tx) {
    let file = *file;
    match lines.iter().find_map(|(y, line)| Some((*y, line.find(diff, file)?))) {
        // Scrolling to a line would open a file that was since folded.
        Some((y, at)) if !diff.collapsed(file) => {
            // Opens the fold the line may be in now, and tells hunk steps where the reader is.
            // It leaves a line that's already on screen about where it is, so then place it.
            diff.scroll_to_line(file, at, tx);
            if let Some(key) = row_key(diff, file, at) {
                tx.scroll_key_to(key, y + nudge);
            }
        }
        _ => diff.scroll_to_file(file, tx),
    }
}

/// The element key of the row showing line `at`, which Rune only tells for the line cursor.
fn row_key(diff: &mut DiffState, file: usize, at: LineRef) -> Option<String> {
    let cursor = diff.cursor();
    diff.set_cursor(Some(DiffLine { file, at }));
    let key = diff.cursor_key();
    diff.set_cursor(cursor);
    key
}

/// The old-side lines shown from unchanged range `gap`: some at its top and some at its bottom.
/// The bottom ones are counted rather than walked, as a whole file can be open.
fn open_runs(diff: &DiffState, file: usize, gap: usize, lines: Range<u32>) -> [Range<u32>; 2] {
    let len = lines.end - lines.start;
    let Some(hidden) = diff.hidden(file, gap) else { return [0..0, 0..0] };
    if hidden == 0 {
        return [lines, 0..0];
    }
    // The top lines sit in rows right after one another; the fold's own row breaks that for
    // those further down.
    let first = diff.row_of_line(file, Side::Old, lines.start);
    let top = first.map_or(0, |first| {
        (0..len.saturating_sub(hidden))
            .take_while(|&i| diff.row_of_line(file, Side::Old, lines.start + i) == Some(first + i as usize))
            .count() as u32
    });
    let bottom = len.saturating_sub(hidden + top);
    [lines.start..lines.start + top, lines.end - bottom..lines.end]
}

fn top(diff: &DiffState) -> Option<Top> {
    let rows = diff.visible_rows();
    let first = diff.row_meta(rows.start).filter(|_| !rows.is_empty())?;
    if first.kind == DiffRowKind::FileHeader {
        return Some((first.file, Vec::new()));
    }
    let mut y = 0.0;
    let mut file = None;
    let mut lines = Vec::new();
    for meta in rows.filter_map(|row| diff.row_meta(row)) {
        // The sticky header covers the first rows.
        if y >= HEADER_H {
            if *file.get_or_insert(meta.file) != meta.file || meta.kind == DiffRowKind::FileHeader {
                break;
            }
            // Old-side numbers stay put while the agent edits.
            let at = meta.old_line.map(|n| LineRef::new(Side::Old, n))
                .or_else(|| meta.new_line.map(|n| LineRef::new(Side::New, n)));
            lines.extend(at.and_then(|at| Some((y, Line::of(diff, meta.file, at)?))));
        }
        y += match meta.kind {
            DiffRowKind::Gap(_) => 32.0,
            DiffRowKind::FileHeader => HEADER_H,
            _ => 20.0,
        };
    }
    Some((file.unwrap_or(first.file), lines))
}

/// Each unchanged range of `file`, before every hunk and after the last: its old-side lines and
/// its first new-side line.
fn gaps(diff: &DiffState, file: usize) -> Vec<(Range<u32>, u32)> {
    let Some(f) = diff.files().get(file) else { return Vec::new() };
    let (mut old, mut new) = (1, 1);
    let mut out: Vec<(Range<u32>, u32)> = f.hunks.iter().map(|hunk| {
        let gap = (old..hunk.first(Side::Old).max(old), new);
        old = hunk.first(Side::Old).saturating_add(hunk.old_count);
        new = hunk.first(Side::New).saturating_add(hunk.new_count);
        gap
    }).collect();
    let end = f.old_len().map_or(old, |n| n.saturating_add(1)).max(old);
    out.push((old..end, new));
    out
}
