//! The Map (`m`): changed files as cards, with lines from each symbol to what it uses. A large
//! change opens as an [`overview`] of every changed file instead (or a list by folder), and draws
//! only the file you pick with the files it links to. The [`api`] review lists the public
//! signatures that changed.
//! Beside the diff (`\`) the two follow each other: the file and symbol you're reading are marked
//! here, and picking one here scrolls the diff to it. A picked symbol's details show underneath:
//! what it's for, what uses it, what it uses and its tests.

mod api;
mod overview;

use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;

use rune::{Color, El, GrowthSpec, Key, Latest, Phase as DragPhase, ScrollSpec, Tx, Waker, col, el, icon, row, text};
use rune_kit::{Kit, SegmentedControl};
use rune_kit::diff::{LineRef, Side};
use rune_kit::node_graph::{EdgeStroke, GraphEdge, GraphNode, GridStyle, NodeGraph, NodeGraphState, PortEndpoint, PortSpec, PortStyle, PortTone};
use rune_theme_opencode::icons as ic;

use super::{button, counts, crumb_button, spacer, split_path, spoken_facts, status_glyph, symbols, tabular};
use crate::map::{At, Card, Item, Link, Map, Ref, Target};
use crate::model::{Change, Status};
use crate::state::{State, View};
use crate::symbols::{Delta, SymbolChange};
use crate::theme::{Tokens, size};

const CARD_W: f32 = 272.0;
const HEAD_H: f32 = 34.0;
const ROW_H: f32 = 24.0;
const SIG_H: f32 = 18.0;
/// What happened to a card's file, in words, and each link it gained or dropped.
const SUMMARY_H: f32 = 22.0;
const NOTE_H: f32 = 20.0;
const CARD_PAD: f32 = 8.0;
/// The tabs over the Map.
const TABS_H: f32 = 32.0;
const GAP_X: f32 = 64.0;
const GAP_Y: f32 = 24.0;
const FOOT_H: f32 = 28.0;
const LIST_ROW_H: f32 = 28.0;
/// Past this many cards, start with the overview: a canvas of 55 files is unreadable.
const CARD_LIMIT: usize = 12;
/// Past this many links, one line per pair of cards instead of one per symbol.
const LINK_LIMIT: usize = 24;
/// Rows a card shows before the rest fold into "N more".
const ROW_LIMIT: usize = 6;
/// New and dropped links a card names before "N more links".
const NOTE_LIMIT: usize = 3;
/// Rows each list in the details shows before "N more".
const REF_LIMIT: usize = 30;
/// A card with more lines than this builds only those near the canvas.
const CULL_AT: usize = 60;
const CULL_OVERSCAN: f32 = 600.0;
const MIN_SCALE: f32 = 0.4;
const MAX_SCALE: f32 = 1.5;
/// Beside the diff, fitting stops here so names stay readable: two columns of cards fit, and the
/// Map pans to the file you're reading.
const READ_SCALE: f32 = 0.7;
const FIT_PAD: f32 = 24.0;

/// What the Map shows, picked with the tabs over it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    /// Cards and links: every file of a small change, or one file of a large one.
    Graph,
    Overview,
    Folders,
    Api,
}

/// The Map's own state. Links are read when it opens, so reviews that never open it pay nothing.
pub struct MapView {
    pub open: bool,
    /// Beside the diff rather than instead of it; kept while the Map is closed.
    pub beside: bool,
    /// How much of the room above both minimums the Map takes beside the diff, 0 to 1.
    share: f32,
    /// The file drawn on its own with the files it links to.
    pub focus: Option<String>,
    /// The symbol whose details show.
    pub pick: Option<At>,
    preview: Option<String>,
    /// The tab you picked; until then, the first one the change offers.
    tab: Option<Page>,
    /// A jump from the Map alone opened the diff, so offer the way back.
    pub back: bool,
    pub map: Option<Rc<Map>>,
    /// The cards on the canvas; empty while the list shows.
    shown: Vec<usize>,
    /// What each of those says about its file, by card.
    notes: Rc<BTreeMap<usize, Rc<Evidence>>>,
    graph: NodeGraphState,
    /// Different cards are on the canvas, so the camera has to find them.
    unfitted: bool,
    /// The retained map's patch indexes belong to a previous list of changes.
    stale: bool,
    job: Latest<Map>,
}

impl Default for MapView {
    fn default() -> MapView {
        MapView {
            open: false,
            beside: false,
            share: 0.6,
            focus: None,
            pick: None,
            preview: None,
            tab: None,
            back: false,
            map: None,
            shown: Vec::new(),
            notes: Rc::default(),
            graph: NodeGraphState::default(),
            unfitted: false,
            stale: false,
            job: Latest::default(),
        }
    }
}

impl MapView {
    pub fn set_waker(&mut self, waker: Waker) {
        self.job.set_waker(waker);
    }

    pub fn clear(&mut self) {
        self.job.cancel();
        self.map = None;
        self.stale = false;
        self.focus = None;
        self.pick = None;
        self.preview = None;
        self.back = false;
        self.shown.clear();
    }

    pub fn changes_replaced(&mut self) {
        self.job.cancel();
        self.stale = self.map.is_some();
    }

    pub fn request(&mut self, changes: &[Change], symbols: &[Vec<SymbolChange>], root: Option<std::path::PathBuf>) {
        self.job.request((changes.to_vec(), symbols.to_vec(), root), |(changes, symbols, root)| crate::map::build_in(&changes, &symbols, root.as_deref()));
    }

    /// Takes a finished map. Returns whether one arrived.
    pub fn poll(&mut self, tx: &mut Tx) -> bool {
        let Some(map) = self.job.take() else { return false };
        self.preview = None;
        // A live refresh keeps the details open, by name: rows move.
        let was = self.pick.and_then(|at| Some((self.picked_path()?, self.map.as_ref()?.item(at)?.change.name.clone())));
        self.pick = was.and_then(|(path, name)| {
            let c = map.cards.iter().position(|c| c.path == path)?;
            Some((c, map.cards[c].items.iter().position(|i| i.change.name == name)?))
        });
        self.map = Some(Rc::new(map));
        self.stale = false;
        self.draw(tx);
        true
    }

    /// What the pane shows now; `None` until the first map arrives.
    pub fn page(&self) -> Option<Page> {
        let map = self.map.as_ref()?;
        let all = pages(map);
        Some(match self.tab {
            Some(Page::Api) => Page::Api,
            _ if self.focus.is_some() => Page::Graph,
            Some(tab) if all.contains(&tab) => tab,
            _ => all[0],
        })
    }

    pub fn is_api(&self) -> bool {
        self.tab == Some(Page::Api)
    }

    pub fn set_page(&mut self, page: Page, tx: &mut Tx) {
        self.tab = Some(page);
        (self.focus, self.pick, self.preview) = (None, None, None);
        self.draw(tx);
    }

    pub fn has_card(&self, path: &str) -> bool {
        self.map.as_ref().is_some_and(|m| m.cards.iter().any(|c| c.path == path))
    }

    pub fn needs_fit(&self) -> bool {
        self.unfitted
    }

    pub fn item_at(&self, patch: usize, line: u32, old_side: bool) -> Option<At> {
        if self.stale {
            return None;
        }
        self.map.as_ref()?.item_at(patch, line, old_side)
    }

    pub fn picked_path(&self) -> Option<String> {
        Some(self.map.as_ref()?.cards.get(self.pick?.0)?.path.clone())
    }

    /// Shows a symbol's details and its links, or none.
    pub fn set_pick(&mut self, pick: Option<At>, tx: &mut Tx) {
        if self.pick != pick {
            // Following a symbol can move to a different group of linked files.
            if self.focus.is_some() && let Some((c, _)) = pick
                && !self.shown.contains(&c) && let Some(card) = self.map.as_ref().and_then(|m| m.cards.get(c))
            {
                self.set_focus(Some(card.path.clone()), tx);
            }
            self.pick = pick;
            self.preview = None;
            self.draw(tx);
        }
    }

    /// Tells the graph how much room the review area, `area` with its toolbar, leaves it.
    pub fn measure(&self, area: [f32; 2]) {
        self.graph.measure_viewport(canvas_size(area, self), FIT_PAD, MIN_SCALE, MAX_SCALE);
    }

    pub fn set_focus(&mut self, path: Option<String>, tx: &mut Tx) {
        let was = std::mem::replace(&mut self.focus, path);
        let back = was.filter(|_| self.page() != Some(Page::Graph));
        self.draw(tx);
        self.fit(self.focus.clone(), tx);
        // Back on the overview or the list, at the file you came from.
        if let Some(was) = back {
            self.reveal(&was, tx);
        }
    }

    /// Brings `path` into view, drawing it with its links if a focused canvas doesn't have it.
    pub fn reveal(&mut self, path: &str, tx: &mut Tx) {
        if self.page() == Some(Page::Overview) {
            return overview::reveal(path.to_owned(), tx);
        }
        let Some(c) = self.map.as_ref().and_then(|m| m.cards.iter().position(|c| c.path == path)) else { return };
        if self.shown.contains(&c) {
            self.graph.reveal_node(&c.to_string().into(), tx);
        } else if self.focus.is_some() {
            self.set_focus(Some(path.to_owned()), tx);
        } else if let Some(i) = self.map.as_ref().and_then(|m| list_lines(m).iter().position(|l| matches!(l, Line::File(at) if *at == c))) {
            tx.scroll_into_view_in("map-list", format!("map-line-{i}"));
        }
    }

    /// Fits the cards to the canvas. Beside the diff they keep a readable size, and `current`
    /// stays in view when they don't all fit.
    pub fn fit(&mut self, current: Option<String>, tx: &mut Tx) {
        if self.map.is_none() {
            return;
        }
        self.unfitted = false;
        tx.read_layout("diff-pane", move |s: &mut State, rect, tx| {
            let pane = rect.map_or([800.0, 640.0], |[_, _, w, h]| [w, h]);
            let size = canvas_size(pane, &s.map);
            s.map.graph.measure_viewport(size, FIT_PAD, if s.map.beside { READ_SCALE } else { MIN_SCALE }, MAX_SCALE);
            s.map.graph.fit_graph(tx);
            if s.map.page() != Some(Page::Graph) {
                // A page of rows opens at the top, or where you were in it.
                if s.map.is_api() {
                    api::reveal(s, tx);
                } else if let Some(path) = current {
                    s.map.reveal(&path, tx);
                }
            } else if s.map.beside {
                // Read from the left, where the users are, unless you're on a file further along.
                if let Some(first) = s.map.shown.first() {
                    let at = |c: &usize| s.map.graph.world_position(&c.to_string().into()).unwrap_or_default();
                    let first = s.map.shown.iter().min_by(|a, b| at(a)[0].total_cmp(&at(b)[0]).then(at(a)[1].total_cmp(&at(b)[1]))).unwrap_or(first).to_string();
                    s.map.graph.reveal_node(&first.into(), tx);
                }
                let path = s.map.focus.as_ref().or(current.as_ref());
                if let Some(c) = path.and_then(|path| s.map.map.as_ref()?.cards.iter().position(|card| &card.path == path))
                    .filter(|c| s.map.shown.contains(c))
                {
                    s.map.graph.reveal_node(&c.to_string().into(), tx);
                }
            }
        });
    }

    /// Lays the cards out again. The camera moves only when different files are on the canvas, so
    /// a live refresh leaves your pan and zoom alone.
    fn draw(&mut self, tx: &mut Tx) {
        let Some(map) = self.map.clone() else { return };
        let paths = |shown: &[usize], map: &Map| shown.iter().filter_map(|&c| map.cards.get(c)).map(|c| c.path.clone()).collect::<Vec<_>>();
        let was: Vec<String> = self.graph.nodes().iter().map(|n| n.title.clone()).collect();
        let focus = self.focus.as_ref().and_then(|p| map.cards.iter().position(|c| &c.path == p));
        self.focus = focus.map(|c| map.cards[c].path.clone());
        self.shown = match (self.page(), focus) {
            (Some(Page::Graph), Some(c)) => std::iter::once(c).chain(map.neighbours(c)).collect(),
            (Some(Page::Graph), None) => (0..map.cards.len()).collect(),
            _ => Vec::new(),
        };
        if self.pick.is_some_and(|(c, _)| !self.shown.contains(&c)) {
            self.pick = None;
            self.preview = None;
        }
        self.notes = Rc::new(self.shown.iter().map(|&c| (c, Rc::new(evidence(&map, c, focus == Some(c))))).collect());
        let camera = self.graph.viewport_snapshot();
        self.graph = graph(&map, &self.shown, &self.notes, focus, self.pick);
        if self.shown.is_empty() {
            return;
        }
        if was == paths(&self.shown, &map) {
            self.graph.restore_viewport(camera, tx);
        } else {
            self.unfitted = true;
        }
    }
}

/// How the Map and the diff share the review area: side by side, or stacked when the window is too
/// narrow to give the diff its minimum width.
pub struct Split {
    pub stacked: bool,
    /// The Map's width, or its height when stacked.
    pub map: f32,
    /// How far the separator can move.
    travel: f32,
}

/// `[w, h]` is the area below the toolbar.
pub fn split([w, h]: [f32; 2], share: f32) -> Split {
    let beside = w - size::HANDLE - size::MAP_MIN_W - size::DIFF_MIN_W;
    let stacked = beside < 0.0;
    let (min, travel) = if stacked { (size::STACK_MIN_H, h - size::HANDLE - 2.0 * size::STACK_MIN_H) } else { (size::MAP_MIN_W, beside) };
    let travel = travel.max(0.0);
    Split { stacked, map: min + (travel * share).round(), travel }
}

/// The Map's pane inside a review area of `[w, h]`, toolbar included.
fn pane_size([w, h]: [f32; 2], view: &MapView) -> [f32; 2] {
    let h = h - size::TOOLBAR_H;
    match split([w, h], view.share) {
        _ if !view.beside => [w, h],
        s if s.stacked => [w, s.map],
        s => [s.map, h],
    }
}

/// The details take at most half the pane.
fn details_h(pane_h: f32) -> f32 {
    size::DETAILS_H.min((pane_h / 2.0).floor())
}

/// The canvas in that pane, under the tabs and over the details and the footer.
fn canvas_size(area: [f32; 2], view: &MapView) -> [f32; 2] {
    let [w, h] = pane_size(area, view);
    let details = if view.pick.is_some() { details_h(h) } else { 0.0 };
    [w.max(1.0), (h - TABS_H - FOOT_H - details).max(1.0)]
}

// ---------- layout ----------

/// The rows a card shows, most important first, and how many it folds away. `all` shows each one,
/// and `pick` always shows.
fn shown_rows(card: &Card, all: bool, pick: Option<usize>) -> (Vec<usize>, usize) {
    let mut order: Vec<usize> = (0..card.items.len()).collect();
    if all || order.len() <= ROW_LIMIT {
        return (order, 0);
    }
    order.sort_by_key(|&i| match card.items[i].change.delta {
        Delta::Signature => 0,
        Delta::Removed => 1,
        Delta::Added => 2,
        Delta::Body => 3,
    });
    let more = order.len() - ROW_LIMIT;
    order.truncate(ROW_LIMIT);
    if let Some(pick) = pick.filter(|p| !order.contains(p)) {
        order[ROW_LIMIT - 1] = pick;
    }
    (order, more)
}

fn signatures(c: &SymbolChange) -> Option<(&str, &str)> {
    match (c.delta, &c.old, &c.new) {
        (Delta::Signature, Some(old), Some(new)) => Some((old, new)),
        _ => None,
    }
}

fn item_h(item: &Item) -> f32 {
    if signatures(&item.change).is_some() { ROW_H + 2.0 * SIG_H + 4.0 } else { ROW_H }
}

/// A card's height above its symbol rows.
fn rows_top(notes: &Evidence) -> f32 {
    HEAD_H + SUMMARY_H + (notes.links.len() + usize::from(notes.more > 0)) as f32 * NOTE_H
}

fn card_h(card: &Card, notes: &Evidence, all: bool, pick: Option<usize>) -> f32 {
    let (rows, more) = shown_rows(card, all, pick);
    let extra = usize::from(more > 0) + usize::from(card.tests > 0);
    rows_top(notes) + rows.iter().map(|&i| item_h(&card.items[i])).sum::<f32>() + extra as f32 * ROW_H + CARD_PAD
}

/// Where each card goes: users on the left, what they use on the right. Same input, same picture.
fn place(heights: &[f32], links: &[(usize, usize)]) -> Vec<[f32; 2]> {
    let n = heights.len();
    // Longest path from a card nothing uses, ignoring links that would close a loop.
    fn visit(c: usize, links: &[(usize, usize)], seen: &mut [u8], order: &mut Vec<usize>, keep: &mut Vec<(usize, usize)>) {
        seen[c] = 1;
        for &(_, to) in links.iter().filter(|l| l.0 == c) {
            if seen[to] != 1 {
                keep.push((c, to));
            }
            if seen[to] == 0 {
                visit(to, links, seen, order, keep);
            }
        }
        seen[c] = 2;
        order.push(c);
    }
    let (mut seen, mut order, mut keep) = (vec![0u8; n], Vec::new(), Vec::new());
    for c in 0..n {
        if seen[c] == 0 {
            visit(c, links, &mut seen, &mut order, &mut keep);
        }
    }
    let mut rank = vec![0usize; n];
    for &c in order.iter().rev() {
        for &(_, to) in keep.iter().filter(|l| l.0 == c) {
            rank[to] = rank[to].max(rank[c] + 1);
        }
    }
    let linked = |c: usize| links.iter().any(|&(a, b)| a == c || b == c);
    let mut columns: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for c in (0..n).filter(|&c| linked(c)) {
        columns.entry(rank[c]).or_default().push(c);
    }
    let mut at = vec![[0.0f32; 2]; n];
    let mut bottom = 0.0f32;
    for (x, mut cards) in columns.into_values().enumerate() {
        // Next to the average height of its users, which keeps most lines short.
        let pull = |c: usize| {
            let ys: Vec<f32> = keep.iter().filter(|l| l.1 == c).map(|l| at[l.0][1]).collect();
            if ys.is_empty() { 0.0 } else { ys.iter().sum::<f32>() / ys.len() as f32 }
        };
        let keys: BTreeMap<usize, f32> = cards.iter().map(|&c| (c, pull(c))).collect();
        cards.sort_by(|a, b| keys[a].total_cmp(&keys[b]).then(a.cmp(b)));
        let mut y = 0.0;
        for c in cards {
            at[c] = [x as f32 * (CARD_W + GAP_X), y];
            y += heights[c] + GAP_Y;
        }
        bottom = bottom.max(y);
    }
    // Cards nothing links to wrap in a grid underneath.
    let mut ends = [bottom; 3];
    for c in (0..n).filter(|&c| !linked(c)) {
        let x = (0..ends.len()).min_by(|a, b| ends[*a].total_cmp(&ends[*b])).unwrap_or(0);
        at[c] = [x as f32 * (CARD_W + GAP_X), ends[x]];
        ends[x] += heights[c] + GAP_Y;
    }
    at
}

/// The part of `pick` on card `c`.
fn pick_on(pick: Option<At>, c: usize) -> Option<usize> {
    pick.filter(|p| p.0 == c).map(|p| p.1)
}

fn graph(map: &Map, shown: &[usize], notes: &BTreeMap<usize, Rc<Evidence>>, focus: Option<usize>, pick: Option<At>) -> NodeGraphState {
    let slot: BTreeMap<usize, usize> = shown.iter().enumerate().map(|(i, &c)| (c, i)).collect();
    // On a focused canvas, only the picked file's links.
    let edges: Vec<_> = map.edges.iter()
        .filter(|e| e.from.0 != e.to.0 && slot.contains_key(&e.from.0) && slot.contains_key(&e.to.0))
        .filter(|e| focus.is_none_or(|f| e.from.0 == f || e.to.0 == f))
        .collect();
    let heights: Vec<f32> = shown.iter().map(|&c| card_h(&map.cards[c], &notes[&c], focus == Some(c), pick_on(pick, c))).collect();
    let mut pairs: Vec<_> = edges.iter().map(|e| (slot[&e.from.0], slot[&e.to.0])).collect();
    pairs.sort_unstable();
    pairs.dedup();
    // A folded row's lines, and every line past the limit, join the cards' headers. The picked
    // symbol's own lines always show which rows they join.
    let whole = edges.len() > LINK_LIMIT;
    let rows: BTreeMap<usize, Vec<usize>> = shown.iter().map(|&c| (c, shown_rows(&map.cards[c], focus == Some(c), pick_on(pick, c)).0)).collect();
    let listed: HashSet<At> = rows.iter().flat_map(|(&c, rows)| rows.iter().map(move |&i| (c, i))).collect();
    let end = |(c, i): At, own: bool| {
        let row = (own || !whole) && listed.contains(&(c, i));
        (c, if row { i.to_string() } else { String::new() })
    };
    let mut lines = BTreeMap::new();
    for e in edges {
        let own = pick.is_some_and(|p| e.from == p || e.to == p);
        lines.entry((own, end(e.from, own), end(e.to, own))).and_modify(|x| if *x != e.link { *x = Link::Same }).or_insert(e.link);
    }
    // Rows get ports only where a line ends, so a card with thousands of symbols doesn't build
    // thousands of them.
    let ends: HashSet<(usize, &str)> = lines.keys().flat_map(|(_, a, b)| [a, b]).map(|(c, id)| (*c, id.as_str())).collect();
    let mut g = NodeGraphState::new().with_allow_cycles(true).with_allow_parallel_edges(true);
    let hidden = PortStyle::new().with_radius(0.5).with_hit_size(1.0);
    for ((&c, at), &h) in shown.iter().zip(place(&heights, &pairs)).zip(&heights) {
        let card = &map.cards[c];
        let mut node = GraphNode::new(c.to_string(), card.path.clone(), at).size(CARD_W, h).draggable(false).selectable(false);
        let mut ports = vec![(String::new(), HEAD_H / 2.0)];
        let mut y = rows_top(&notes[&c]);
        for &i in &rows[&c] {
            let id = i.to_string();
            if ends.contains(&(c, id.as_str())) {
                ports.push((id, y + ROW_H / 2.0));
            }
            y += item_h(&card.items[i]);
        }
        for (id, y) in ports {
            for port in [PortSpec::input(format!("in{id}"), ""), PortSpec::output(format!("out{id}"), "")] {
                g.set_port_style(PortEndpoint::new(c.to_string(), port.id.as_str()), hidden);
                node = node.port(port.offset(y / h));
            }
        }
        g.add_node(node);
    }
    for (n, ((own, (a, from), (b, to)), link)) in lines.into_iter().enumerate() {
        let mut edge = GraphEdge::new(n.to_string(), PortEndpoint::new(a.to_string(), format!("out{from}")), PortEndpoint::new(b.to_string(), format!("in{to}")));
        edge.selectable = false;
        // Tones, not colors, so the lines follow a theme change.
        let (tone, stroke) = match link {
            Link::Same => (PortTone::Neutral, EdgeStroke::new().with_opacity(if own { 1.0 } else { 0.45 }).with_width(1.0)),
            Link::Added => (PortTone::Success, EdgeStroke::new().with_width(1.5)),
            Link::Removed => (PortTone::Danger, EdgeStroke::new().with_width(1.5).with_dash([4.0, 4.0])),
        };
        let stroke = if pick.is_some() && !own { stroke.with_opacity(0.15) } else { stroke };
        g.add_edge_with_stroke(edge.tone(tone), stroke);
    }
    g
}

// ---------- what a card says about its file ----------

/// A link a file gained or dropped, seen from its card.
#[derive(Clone, Debug, PartialEq)]
struct LinkNote {
    link: Link,
    /// The card uses `name`, rather than `name` using the card.
    uses: bool,
    name: String,
    path: String,
    /// The symbol whose code holds the use, and the place of that use.
    at: At,
    to: (usize, u32, bool),
}

impl LinkNote {
    fn words(&self) -> &'static str {
        match (self.uses, self.link) {
            (true, Link::Removed) => "No longer uses",
            (true, _) => "Now uses",
            (false, Link::Removed) => "No longer used by",
            (false, _) => "Now used by",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Evidence {
    summary: String,
    links: Vec<LinkNote>,
    /// Links left out.
    more: usize,
}

/// What happened to a file, in a few words: `2 signatures changed, 1 removed`.
fn summary(card: &Card) -> String {
    let tally = crate::symbols::Tally::of(card.items.iter().map(|i| &i.change));
    match card.status {
        Status::Added if tally.added > 0 => return format!("New file, {}", plural(tally.added, "symbol", "symbols")),
        Status::Added => return "New file".to_owned(),
        Status::Deleted => return "File removed".to_owned(),
        Status::Modified => {}
    }
    let mut parts = Vec::new();
    if tally.signature > 0 {
        parts.push(plural(tally.signature, "signature changed", "signatures changed"));
    }
    for (n, what) in [(tally.removed, "removed"), (tally.added, "added")] {
        if n > 0 {
            parts.push(format!("{n} {what}"));
        }
    }
    if parts.is_empty() {
        parts.push(if tally.body > 0 { plural(tally.body, "body changed", "bodies changed") } else { "Only tests changed".to_owned() });
    }
    parts.join(", ")
}

/// The summary, and the links to other files that are new or gone. A symbol the file already used
/// elsewhere is neither. `all` names every one.
fn evidence(map: &Map, c: usize, all: bool) -> Evidence {
    let mut ends: BTreeMap<(bool, At), (Link, crate::map::Edge)> = BTreeMap::new();
    for e in map.edges.iter().filter(|e| (e.from.0 == c) != (e.to.0 == c)) {
        let uses = e.from.0 == c;
        ends.entry((uses, if uses { e.to } else { e.from })).and_modify(|x| if x.0 != e.link { x.0 = Link::Same }).or_insert((e.link, *e));
    }
    let mut links: Vec<LinkNote> = ends.into_iter().filter(|(_, (link, _))| *link != Link::Same).filter_map(|((uses, other), (link, e))| {
        let name = map.item(other)?.change.name.clone();
        Some(LinkNote { link, uses, name, path: map.cards[other.0].path.clone(), at: e.from, to: map.use_at(e.from, link, e.line)? })
    }).collect();
    links.sort_by_key(|l| (!l.uses, l.link));
    let more = if all { 0 } else { links.len().saturating_sub(NOTE_LIMIT) };
    links.truncate(links.len() - more);
    Evidence { summary: summary(&map.cards[c]), links, more }
}

// ---------- cards ----------

/// Both signatures without the front they share, so the part that changed is in view.
fn trim_shared(old: &str, new: &str) -> (String, String) {
    let same = old.char_indices().zip(new.chars()).find(|((_, a), b)| a != b).map_or(old.len().min(new.len()), |((i, _), _)| i);
    let cut = old[..same].rfind(['(', ',']).map_or(0, |i| i + 1);
    if cut < 12 {
        return (old.to_owned(), new.to_owned());
    }
    (format!("…{}", &old[cut..]), format!("…{}", &new[cut..]))
}

/// The 2 px bar of a selected row, as in Changes.
fn rail(t: &Tokens, row_h: f32) -> El {
    el().absolute(0.0, (row_h - 16.0) / 2.0).size(2.0, 16.0).radius(1.0).fill(t.accent)
}

/// Where the reader is: the file, and the line a symbol jump landed on.
type Here = (usize, Option<LineRef>);

fn is_here(item: &Item, here: Option<Here>) -> bool {
    let c = &item.change;
    here.is_some_and(|(file, at)| item.patch == file && at.is_some_and(|at| at.line == c.line && c.old_side == (at.side == Side::Old)))
}

fn jump_from_map(s: &mut State, (file, line, old_side): (usize, u32, bool), tx: &mut Tx) {
    if !s.map.stale {
        s.jump_to_symbol(file, line, old_side, tx);
    }
}

fn press_symbol(s: &mut State, at: At, (file, line, old_side): (usize, u32, bool), tx: &mut Tx) {
    if s.map.stale {
        return;
    }
    // In the Map alone the first press shows the details, the next one opens the diff.
    if s.view() == View::Map && s.map.pick == Some(at) {
        s.jump_to_symbol(file, line, old_side, tx);
    } else {
        s.explore(at, (file, line, old_side), tx);
    }
}

fn item_row(k: &Kit, t: &Tokens, c: usize, i: usize, path: &str, item: &Item, on: bool) -> El {
    let slot = el().size(12.0, 16.0).center();
    let change = &item.change;
    let dot = el().size(6.0, 6.0).radius(3.0);
    let (glyph, ink) = match change.delta {
        Delta::Added => (text("+").font(k.ty.ui_medium).color(t.added), t.text),
        Delta::Removed => (text("−").font(k.ty.ui_medium).color(t.deleted), t.text3),
        Delta::Signature => (dot.fill(t.modified), t.text),
        Delta::Body => (dot.border(1.0, t.text3), t.text),
    };
    let split = change.name.rfind("::").map(|i| i + 2).or_else(|| change.name.rfind('.').map(|i| i + 1)).unwrap_or(0);
    let (owner, name) = change.name.split_at(split);
    let mut words = row().grow(1.0).shrink().items_center();
    if !owner.is_empty() {
        words = words.child(text(owner.to_owned()).font(k.ty.mono).color(t.text3).max_lines(1));
    }
    let mut head = row().w_full().h(ROW_H).px(10.0).gap(8.0).items_center()
        .child(slot.child(glyph))
        .child(words.child(text(name.to_owned()).font(k.ty.mono).color(ink).max_lines(1).shrink().elide_middle()));
    if change.breaking() {
        head = head.child(icon(&ic::WARNING, 12.0).color(t.deleted));
    }
    let tip = symbols::tip(change);
    let mut out = col().key(format!("map-item-{c}-{i}")).w_full().h(item_h(item))
        .fill(if on { t.selected } else { Color::TRANSPARENT }).hover_fill(if on { t.selected } else { t.hover })
        .role("button").focusable(true).press_on_return().label(symbols::spoken(path, change)).help(tip[0].clone())
        .focus_ring(2.0, -2.0, t.accent)
        .child(head);
    for more in &tip[1..] {
        out = out.help_row(more.clone());
    }
    if let Some((old, new)) = signatures(change) {
        let line = |sig: String, fill: Color, ink: Color| row().w_full().h(SIG_H).pl(30.0).pr(10.0).items_center().fill(fill)
            .child(text(sig).font(k.ty.mono).color(ink).max_lines(1).shrink());
        let (old, new) = trim_shared(old, new);
        out = out.child(line(old, t.deleted_bg, t.deleted)).child(line(new, t.added_bg, t.added));
    }
    if on {
        out = out.child(rail(t, ROW_H));
    }
    let to = (item.patch, change.line, change.old_side);
    out.on_press(move |s: &mut State, tx: &mut Tx| press_symbol(s, (c, i), to, tx))
}

fn quiet_row(k: &Kit, t: &Tokens, words: String) -> El {
    row().w_full().h(ROW_H).pl(30.0).pr(10.0).items_center().child(text(words).font(k.ty.small_medium).color(t.text3))
}

/// A line of a card that shows the rest of it on its own.
fn more_row(k: &Kit, t: &Tokens, key: String, words: String, path: &str) -> El {
    let label = format!("Show {words} in {path}");
    let path = path.to_owned();
    quiet_row(k, t, words).key(key).hover_fill(t.hover)
        .role("button").focusable(true).press_on_return().label(label).help("Show every symbol and its links")
        .focus_ring(2.0, -2.0, t.accent)
        .on_press(move |s: &mut State, tx: &mut Tx| s.map.set_focus(Some(path.clone()), tx))
}

/// A new or dropped link in words. A press goes to the line of the use, like a symbol row's.
fn note_row(k: &Kit, t: &Tokens, key: String, note: &LinkNote) -> El {
    let (sign, ink) = if note.link == Link::Removed { ("−", t.deleted) } else { ("+", t.added) };
    let (at, to) = (note.at, note.to);
    row().key(key).w_full().h(NOTE_H).px(10.0).gap(8.0).items_center()
        .role("button").focusable(true).press_on_return().label(format!("{} {}, {}", note.words(), note.name, note.path))
        .help(note.path.clone()).help_row(if to.2 { format!("Old line {}", to.1) } else { format!("Line {}", to.1) })
        .hover_fill(t.hover).focus_ring(2.0, -2.0, t.accent)
        .child(el().size(12.0, 16.0).center().child(text(sign).font(k.ty.ui_medium).color(ink)))
        .child(text(note.words()).font(k.ty.small).color(t.text2).max_lines(1))
        .child(text(note.name.clone()).font(k.ty.mono).color(if note.link == Link::Removed { t.text3 } else { t.text }).max_lines(1).shrink().elide_middle())
        .on_press(move |s: &mut State, tx: &mut Tx| press_symbol(s, at, to, tx))
}

type Build = Box<dyn FnOnce() -> El>;

/// Stands in for a card's lines outside the canvas, so one with thousands of symbols only builds
/// those in view. The first and last lines stay, where Tab and Shift+Tab come in, and so do the
/// line with keyboard focus and the ones next to it.
struct Window {
    /// Top and bottom of what's in view, from the card's top.
    view: [f32; 2],
    lines: Vec<(String, f32, Build)>,
}

impl Window {
    fn add(&mut self, key: String, h: f32, build: impl FnOnce() -> El + 'static) {
        self.lines.push((key, h, Box::new(build)));
    }

    fn finish(self, y: f32, mut out: El) -> El {
        let keep: Vec<bool> = if self.lines.len() <= CULL_AT {
            vec![true; self.lines.len()]
        } else {
            let focused: Vec<bool> = self.lines.iter().map(|(key, ..)| rune::runtime::focus_target_key_matches(|k| k.ends_with(key.as_str()))).collect();
            let mut top = y;
            self.lines.iter().enumerate().map(|(i, &(_, h, _))| {
                let seen = top + h >= self.view[0] && top <= self.view[1];
                top += h;
                seen || i == 0 || i + 1 == focused.len() || focused[i.saturating_sub(1)..(i + 2).min(focused.len())].contains(&true)
            }).collect()
        };
        let mut gap = 0.0;
        for ((_, h, build), keep) in self.lines.into_iter().zip(keep) {
            if keep {
                if gap > 0.0 {
                    out = out.child(el().w_full().h(std::mem::take(&mut gap)));
                }
                out = out.child(build());
            } else {
                gap += h;
            }
        }
        if gap > 0.0 {
            out = out.child(el().w_full().h(gap));
        }
        out
    }
}

#[allow(clippy::too_many_arguments)]
fn card_el(k: &Kit, t: &Tokens, c: usize, card: &Card, notes: &Rc<Evidence>, all: bool, current: bool, here: Option<Here>, pick: Option<usize>, view: [f32; 2]) -> El {
    let path = card.path.clone();
    let (rows, more) = shown_rows(card, all, pick);
    // One selection: a symbol takes it from its file, as in Changes.
    let picked = pick.or_else(|| rows.iter().copied().find(|&i| current && is_here(&card.items[i], here)));
    let on = current && picked.is_none();
    let gone = card.status == Status::Deleted;
    let (dir, name) = split_path(&card.path);
    let title = text(name.to_owned()).font(k.ty.ui_medium).color(if gone { t.text2 } else { t.text }).max_lines(1).shrink().elide_middle();
    let head = row().key(format!("map-card-{c}")).w_full().h(HEAD_H).px(10.0).gap(8.0).items_center()
        .role("button").focusable(true).press_on_return()
        .label(format!("Show {} in the diff{}", card.path, spoken_facts(card.status, card.additions, card.deletions, card.risks() > 0))).help(card.path.clone())
        .radius(7.0).fill(if on { t.selected } else if gone { t.deleted_bg } else { Color::TRANSPARENT }).hover_fill(if on { t.selected } else { t.hover })
        .focus_ring(2.0, -2.0, t.accent)
        .child(status_glyph(k, t, card.status))
        .child(if gone { title.strike(0, name.len(), Some(t.deleted)) } else { title })
        // The folder takes only what the name leaves.
        .child(row().w(0.0).grow(1.0).shrink().child(text(dir.to_owned()).font(k.ty.small).color(t.text3).max_lines(1).shrink().elide_middle()))
        .child(counts(k, t, card.additions, card.deletions))
        .on_press(move |s: &mut State, tx: &mut Tx| {
            if let Some(file) = s.file_by_path(&path) {
                s.go_to_file(file, tx);
            }
        });
    let head = if on { head.child(rail(t, HEAD_H)) } else { head };
    // A removed file is an outline of what was there.
    let frame = col().w_full().h_full().radius(8.0).fill(t.list);
    let frame = if gone { frame.border(1.0, t.deleted).border_dash(4.0, 4.0) } else { frame.border(1.0, t.border) };
    let out = frame.child(head).child(row().key(format!("map-summary-{c}")).w_full().h(SUMMARY_H).pl(30.0).pr(10.0).items_center()
        .child(text(notes.summary.clone()).font(k.ty.small).color(t.text2).max_lines(1).shrink()));
    let mut lines = Window { view, lines: Vec::new() };
    let (kit, tok) = (k, t);
    let (k, t) = (k.clone(), *t);
    for i in 0..notes.links.len() {
        let key = format!("map-note-{c}-{i}");
        let (k, notes, key_) = (k.clone(), notes.clone(), key.clone());
        lines.add(key, NOTE_H, move || note_row(&k, &t, key_, &notes.links[i]));
    }
    if notes.more > 0 {
        let (k, path, words) = (k.clone(), card.path.clone(), plural(notes.more, "more link", "more links"));
        lines.add(format!("map-more-links-{c}"), NOTE_H, move || more_row(&k, &t, format!("map-more-links-{c}"), words, &path).h(NOTE_H));
    }
    for i in rows {
        let (k, path, item) = (k.clone(), card.path.clone(), card.items[i].clone());
        lines.add(format!("map-item-{c}-{i}"), item_h(&item), move || item_row(&k, &t, c, i, &path, &item, picked == Some(i)));
    }
    let mut out = lines.finish(HEAD_H + SUMMARY_H, out);
    let (k, t) = (kit, tok);
    if more > 0 {
        out = out.child(more_row(k, t, format!("map-more-{c}"), format!("{more} more"), &card.path));
    }
    if card.tests > 0 {
        out = out.child(quiet_row(k, t, plural(card.tests, "test", "tests")));
    }
    out
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

// ---------- the list, for large changes ----------

enum Line {
    Folder(String),
    File(usize),
}

/// Every card under its folder, folders in path order.
fn list_lines(map: &Map) -> Vec<Line> {
    let mut folders: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (c, card) in map.cards.iter().enumerate() {
        folders.entry(split_path(&card.path).0).or_default().push(c);
    }
    folders.into_iter().flat_map(|(dir, cards)| {
        let dir = if dir.is_empty() { "/" } else { dir };
        std::iter::once(Line::Folder(dir.to_owned())).chain(cards.into_iter().map(Line::File))
    }).collect()
}

/// `narrow` keeps room for the name beside the diff: what's left out is in Changes.
fn file_line(k: &Kit, t: &Tokens, map: &Map, c: usize, on: bool, narrow: bool) -> El {
    let card = &map.cards[c];
    let quiet = |words: String, w: f32| tabular(text(words).font(k.ty.small).color(t.text3).max_lines(1)).w(w);
    let links = map.neighbours(c).len();
    let path = card.path.clone();
    let mut out = row().w_full().h(LIST_ROW_H).px(12.0).gap(8.0).items_center().radius(4.0)
        .role("button").focusable(true).press_on_return()
        .label(format!("Show links for {}{}", card.path, spoken_facts(card.status, card.additions, card.deletions, card.risks() > 0))).help(card.path.clone())
        .fill(if on { t.selected } else { Color::TRANSPARENT }).hover_fill(if on { t.selected } else { t.hover })
        .focus_ring(2.0, -2.0, t.accent)
        .child(status_glyph(k, t, card.status))
        .child(text(split_path(&card.path).1.to_owned()).font(if on { k.ty.ui_medium } else { k.ty.ui }).color(t.text).max_lines(1).grow(1.0).shrink().elide_middle());
    let risk = match card.risks() {
        0 => None,
        1 => Some("1 change may break callers".to_owned()),
        n => Some(format!("{n} changes may break callers")),
    };
    if let Some(tip) = risk {
        out = out.child(if narrow { icon(&ic::WARNING, 12.0).color(t.deleted).help(tip) } else { symbols::risk_tag(k, t, tip) });
    }
    if !narrow {
        out = out.child(quiet(plural(card.items.len(), "symbol", "symbols"), 72.0));
    }
    if on {
        out = out.child(rail(t, LIST_ROW_H));
    }
    out.child(quiet(if links == 0 { String::new() } else { plural(links, "linked file", "linked files") }, 84.0))
        .child(row().w(88.0).child(spacer()).child(counts(k, t, card.additions, card.deletions)))
        .on_press(move |s: &mut State, tx: &mut Tx| s.open_from_map(&path, tx))
}

fn list(k: &Kit, t: &Tokens, map: Rc<Map>, current: Option<String>, narrow: bool) -> El {
    let lines = list_lines(&map);
    let (k, t) = (k.clone(), *t);
    let rows = col().key("map-rows").w_full().growth(GrowthSpec::default()).virtual_rows(
        lines.len(),
        LIST_ROW_H,
        |_: &State, i| format!("map-line-{i}").into(),
        move |_: &State, i| match lines.get(i) {
            Some(Line::Folder(dir)) => row().w_full().h(LIST_ROW_H).px(12.0).items_center()
                .child(text(dir.clone()).font(k.ty.small_medium).color(t.text3).max_lines(1).shrink().elide_middle()),
            Some(&Line::File(c)) => file_line(&k, &t, &map, c, current.as_ref() == Some(&map.cards[c].path), narrow),
            None => el(),
        },
    );
    let list = col().key("map-list").w_full().grow(1.0).shrink().px(4.0).py(4.0).scroll(ScrollSpec { stick_bottom: false }).child(rows);
    super::arrows_within(list, "map-list")
}

// ---------- the picked symbol ----------

/// One end of a link in the details: a press goes to it, and shows its own details when it has a
/// row on the Map.
fn ref_row(k: &Kit, t: &Tokens, key: String, r: &Ref, preview: Option<&str>) -> El {
    let slot = el().size(12.0, 16.0).center();
    let (glyph, what) = match r.link {
        Some(Link::Added) => (slot.child(text("+").font(k.ty.ui_medium).color(t.added)), "New use"),
        Some(Link::Removed) => (slot.child(text("−").font(k.ty.ui_medium).color(t.deleted)), "Dropped use"),
        Some(Link::Same) => (slot, "Used before too"),
        None if matches!(r.target, Target::Checkout(_)) => (slot, "Preview local checkout"),
        None => (slot, "Not changed"),
    };
    let file = split_path(&r.path).1.to_owned();
    let mut out = row().key(key.clone()).w_full().h(ROW_H).px(12.0).gap(8.0).items_center()
        .role("button").focusable(true).press_on_return().label(format!("{}, {}, {what}", r.name, r.path))
        .help(what).help_row(format!("{}{}:{}", if r.old_side { "old " } else { "" }, r.path, r.line))
        .hover_fill(t.hover).focus_ring(2.0, -2.0, t.accent)
        .child(glyph)
        .child(text(r.name.clone()).font(k.ty.mono).color(if r.link == Some(Link::Removed) { t.text3 } else { t.text }).max_lines(1).shrink().elide_middle())
        .child(text(file).font(k.ty.small).color(t.text3).max_lines(1).shrink())
        .child(spacer());
    let patch = match &r.target {
        Target::Patch(patch) => *patch,
        Target::Checkout(code) => {
            let open = preview == Some(&key);
            let row = col().key(format!("{key}-local")).w_full();
            let button = out.child(text(format!("Local :{}", r.line)).font(k.ty.small).color(t.text3))
                .checked(open).on_press(move |s: &mut State| s.map.preview = (!open).then(|| key.clone()));
            let row = row.child(button);
            return if open {
                row.child(text(format!("{}:{}\n{code}", r.path, r.line))
                    .font(k.ty.mono).color(t.text2).wrap().selectable(true).px(12.0).pb(8.0))
            } else {
                row
            };
        }
    };
    if r.link.is_none() {
        out = out.child(text("Not changed").font(k.ty.small).color(t.text3).max_lines(1));
    }
    let (at, to) = (r.at, (patch, r.line, r.old_side));
    out.on_press(move |s: &mut State, tx: &mut Tx| {
        if s.map.stale {
            return;
        }
        match at {
            Some(at) => s.explore(at, to, tx),
            None => s.open_use(to.0, to.1, to.2, tx),
        }
    })
}

/// `unclear` when the picked symbol's name can't tell every use, so nobody reads "none" into it.
fn ref_list(k: &Kit, t: &Tokens, title: &str, refs: &[Ref], unclear: bool, preview: Option<&str>) -> El {
    let count = match (refs.len(), unclear) {
        (0, true) => text("Unclear: name isn't unique"),
        (0, false) => text("None found"),
        (n, true) => tabular(text(format!("{n}, maybe more"))),
        (n, false) => tabular(text(n.to_string())),
    };
    let count = if unclear { count.help("Uses are matched by name, and other code has this name too") } else { count };
    let mut out = col().w_full().child(row().w_full().h(ROW_H).px(12.0).gap(8.0).items_center()
        .child(super::label(k, t, title)).child(count.font(k.ty.small).color(t.text3)));
    for (i, r) in refs.iter().take(REF_LIMIT).enumerate() {
        out = out.child(ref_row(k, t, format!("map-ref-{title}-{i}"), r, preview));
    }
    if refs.len() > REF_LIMIT {
        out = out.child(quiet_row(k, t, format!("{} more", refs.len() - REF_LIMIT)));
    }
    out
}

/// What the picked symbol is for and what it connects to.
fn details(s: &State, k: &Kit, t: &Tokens, map: &Map, at: At, wide: bool) -> Option<El> {
    let item = map.item(at)?;
    let change = &item.change;
    let about = map.about(at);
    let mut head = row().w_full().h(size::TOOLBAR_H).pl(12.0).pr(8.0).gap(8.0).items_center()
        .child(text(change.name.clone()).font(k.ty.mono).color(t.text).max_lines(1).shrink().elide_middle())
        .child(text(symbols::change_words(change.delta)).font(k.ty.small).color(t.text2).max_lines(1));
    if change.breaking() {
        head = head.child(symbols::risk_tag(k, t, "Callers of this public API may break".to_owned()));
    }
    head = head.child(spacer());
    if s.view() == View::Map {
        let to = (item.patch, change.line, change.old_side);
        head = head.child(button(k, t, "map-details-open", "Show in diff").on_press(move |s: &mut State, tx: &mut Tx| jump_from_map(s, to, tx)));
    }
    head = head.child(super::crumb_button(t, "map-details-close", &ic::CLOSE, "Close details  Esc").on_press(|s: &mut State, tx: &mut Tx| s.close_details(tx)));
    // A new symbol to read starts at the top.
    let mut body = col().key(format!("map-details-{}-{}", at.0, at.1)).w_full().grow(1.0).shrink().pb(8.0).scroll(ScrollSpec { stick_bottom: false });
    let mut intro = col().w_full().px(12.0).pb(4.0).gap(4.0);
    if let Some(doc) = &item.doc {
        intro = intro.child(text(doc.clone()).font(k.ty.ui).color(t.text2).wrap().selectable(true));
    }
    if let Some(sig) = change.new.as_ref().or(change.old.as_ref()) {
        intro = intro.child(text(sig.clone()).font(k.ty.mono).color(t.text3).wrap().selectable(true));
    }
    let lists = [("Used by", &about.used_by, item.unclear), ("Uses", &about.uses, about.uncertain_uses), ("Tests", &about.tests, item.unclear)]
        .map(|(title, refs, unclear)| ref_list(k, t, title, refs, unclear, s.map.preview.as_deref()));
    // Side by side when there's room, so all three show at once.
    body = body.child(intro).child(if wide { row().w_full().items_start().children(lists.map(|l| l.w(0.0).grow(1.0))) } else { col().w_full().children(lists) });
    Some(col().key("map-details").w_full().fill(t.list).border_sides([1.0, 0.0, 0.0, 0.0], t.border).child(head).child(body))
}

// ---------- the pane ----------

/// The pages this change offers, the one it opens on first.
fn pages(map: &Map) -> &'static [Page] {
    if map.cards.len() > CARD_LIMIT {
        &[Page::Overview, Page::Folders, Page::Api]
    } else if map.cards.is_empty() && map.files.len() > CARD_LIMIT {
        &[Page::Overview, Page::Api]
    } else if map.files.len() > CARD_LIMIT {
        // Few enough cards to draw, but the rest (docs, config) only show in the overview.
        &[Page::Graph, Page::Overview, Page::Api]
    } else {
        &[Page::Graph, Page::Api]
    }
}

/// The row over the Map: the way back from one file, then the pages.
fn tabs(s: &State, k: &Kit, t: &Tokens, map: &Map, page: Page, wide: bool) -> El {
    let all = pages(map);
    let risks: usize = map.cards.iter().map(Card::risks).sum();
    let api = if risks > 0 { format!("API review {risks}") } else { "API review".to_owned() };
    let words: Vec<&str> = all.iter().map(|p| match p {
        Page::Graph => "Links",
        Page::Overview => "Overview",
        Page::Folders => "Folders",
        Page::Api => &api,
    }).collect();
    let mut control = SegmentedControl::new(&words, all.iter().position(|p| *p == page)).key("map-pages").fit().label("Map page");
    for (i, p) in all.iter().enumerate() {
        let (key, help) = match p {
            Page::Graph => ("map-page-links", "Changed files and what uses them"),
            Page::Overview => ("map-page-overview", "Every changed file, sized by changed lines"),
            Page::Folders => ("map-page-folders", "Files with changed symbols, by folder"),
            Page::Api => ("map-page-api", "Public signatures changed or removed  ⇧A"),
        };
        control = control.segment_key(i, key).help(i, help);
    }
    let mut bar = row().key("map-tabs").w_full().h(TABS_H).px(8.0).gap(8.0).items_center().border_sides([0.0, 0.0, 1.0, 0.0], t.border);
    if s.map.focus.is_some() {
        bar = bar.child(crumb_button(t, "map-all", &ic::CHEVRON_LEFT, "Show all files  Esc").label("All files")
            .press_on_return().on_press(|s: &mut State, tx: &mut Tx| s.map.set_focus(None, tx)));
    }
    bar = bar.child(control.on_pick(move |s: &mut State, i, tx: &mut Tx| s.show_page(all[i], tx)).build(k)).child(spacer());
    if page == Page::Overview && wide {
        bar = bar.child(text("Larger tile, more lines changed").font(k.ty.small).color(t.text3).max_lines(1));
    }
    bar
}

fn footer(k: &Kit, t: &Tokens, map: &Map) -> El {
    let mut bar = row().key("map-footer").w_full().h(FOOT_H).px(12.0).gap(16.0).items_center().border_sides([1.0, 0.0, 0.0, 0.0], t.border);
    let tally = crate::symbols::Tally::of(map.cards.iter().flat_map(|c| &c.items).map(|i| &i.change));
    for (n, one, many, ink) in [
        (tally.signature, "signature", "signatures", t.modified),
        (tally.added, "added", "added", t.added),
        (tally.removed, "removed", "removed", t.deleted),
        (tally.body, "body", "bodies", t.text2),
    ] {
        if n > 0 {
            bar = bar.child(row().gap(4.0).items_center()
                .child(tabular(text(n.to_string()).font(k.ty.mono).color(ink)))
                .child(text(if n == 1 { one } else { many }).font(k.ty.small).color(t.text2)));
        }
    }
    bar = bar.child(spacer());
    if !map.other.is_empty() {
        let mut names = map.other.iter().take(12).cloned().collect::<Vec<_>>();
        if map.other.len() > names.len() {
            names.push(format!("and {} more", map.other.len() - names.len()));
        }
        bar = bar.child(text(plural(map.other.len(), "other file", "other files")).font(k.ty.small).color(t.text3).help(names.join("\n")));
    }
    bar
}

/// The separator between the Map and the diff.
pub fn resize(t: &Tokens, split: &Split) -> El {
    let (stacked, travel) = (split.stacked, split.travel.max(1.0));
    super::separator(t, "map-resize", stacked, "Resize Map and diff", if stacked { "Drag to resize Map and diff  ↑ or ↓ when focused" } else { "Drag to resize Map and diff  ← or → when focused" })
        .on_key(move |s: &mut State, ev, tx| {
            let step = match &ev.key {
                _ if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt => return false,
                Key::Left if !stacked => -24.0,
                Key::Right if !stacked => 24.0,
                Key::Up if stacked => -24.0,
                Key::Down if stacked => 24.0,
                _ => return false,
            };
            s.map.share = (s.map.share + step / travel).clamp(0.0, 1.0);
            s.resized(tx);
            tx.instant();
            true
        })
        .on_drag(move |s: &mut State, drag, tx| {
            if drag.phase == DragPhase::Down {
                drag.data = s.map.share;
            }
            let moved = if stacked { drag.dy } else { drag.dx };
            s.map.share = if drag.cancelled() { drag.data } else { (drag.data + moved / travel).clamp(0.0, 1.0) };
            tx.instant();
            if drag.phase == DragPhase::Up {
                s.resized(tx);
            }
        })
}

/// How the review area, `[w, h]` with its toolbar, divides now.
pub fn split_now(s: &State, [w, h]: [f32; 2]) -> Split {
    split([w, h - size::TOOLBAR_H], s.map.share)
}

/// The Map for a review area of `area`, toolbar included. The caller sizes the pane.
pub fn pane(s: &State, area: [f32; 2], k: &Kit, t: &Tokens) -> El {
    let out = col().key("map").shrink();
    // Reading the links takes a few milliseconds; nothing flashes meanwhile.
    let Some(map) = s.map.map.clone() else { return out };
    let Some(page) = s.map.page() else { return out };
    let wide = canvas_size(area, &s.map)[0] >= size::LIST_WIDE_W;
    let out = out.child(tabs(s, k, t, &map, page, wide));
    let foot = footer(k, t, &map);
    // Activity details hide the diff, and Changes drops its selection then too.
    let file = s.preview.is_none().then(|| s.current_file());
    let current = file.and_then(|i| s.changes.get(i)).map(|c| c.file.clone());
    let here = file.filter(|_| !s.map.stale).map(|i| (i, s.current_line().map(|(_, at)| at)));
    match page {
        Page::Api => return out.child(api::pane(s, k, t, map)).child(foot),
        Page::Overview => return out.child(overview::pane(k, t, map, current, canvas_size(area, &s.map)[0])).child(foot),
        Page::Folders => return out.child(list(k, t, map, current, !wide)).child(foot),
        Page::Graph if map.cards.is_empty() => return out.child(super::note(k, t, "No changed functions or types found")),
        Page::Graph => {}
    }
    let notes = s.map.notes.clone();
    let (focus, pick) = (s.map.focus.clone(), s.map.pick);
    // Panning rebuilds the view, and the margin covers what moves before it does.
    let [_, top, _, height] = s.map.graph.visible_world_rect(canvas_size(area, &s.map), CULL_OVERSCAN);
    let [w, h] = pane_size(area, &s.map);
    let about = pick.and_then(|at| details(s, k, t, &map, at, w >= size::LIST_WIDE_W)).map(|d| d.h(details_h(h)));
    let (kit, tok) = (k.clone(), *t);
    let canvas = NodeGraph::new(|s: &mut State| &mut s.map.graph)
        .key("map-graph").label("Changed code").read_only(true).grid(GridStyle::None).edge_width(1.5)
        .padding(FIT_PAD).min_scale(MIN_SCALE).max_scale(MAX_SCALE)
        .with_look(move |l| {
            l.pane_fill = tok.diff;
            l.edge = tok.text3;
            l.success = tok.added;
            l.danger = tok.deleted;
        })
        .node_view(move |node, _, _| {
            let view = [top - node.position[1], top + height - node.position[1]];
            let c = node.id.as_str().parse::<usize>().unwrap_or(usize::MAX);
            map.cards.get(c).zip(notes.get(&c)).map_or_else(el, |(card, notes)| {
                card_el(&kit, &tok, c, card, notes, focus.as_ref() == Some(&card.path), current.as_ref() == Some(&card.path), here, pick_on(pick, c), view)
            })
        })
        .build(&s.map.graph, canvas_size(area, &s.map), k);
    let mut canvas = col().key("map-canvas").w_full().grow(1.0).shrink().child(canvas);
    hide_ports(&mut canvas);
    out.child(super::arrows_within(canvas, "map-canvas")).children(about).child(foot)
}

/// Ports only anchor the lines here, and Rune always makes them buttons that take focus: take
/// them off the Tab order and away from screen readers.
fn hide_ports(parent: &mut El) {
    for child in &mut parent.children {
        if child.key.as_deref().is_some_and(|key| key.starts_with("map-graph:port:")) {
            *child = std::mem::replace(child, el()).focusable(false).a11y_hidden();
        } else {
            hide_ports(child);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn users_sit_left_of_what_they_use_and_loops_still_place() {
        let at = place(&[100.0; 5], &[(0, 1), (1, 2), (0, 2)]);
        assert!(at[0][0] < at[1][0] && at[1][0] < at[2][0]);
        assert!(at[3][1] > at[0][1] && at[3][1] == at[4][1] && at[3][0] != at[4][0], "unlinked cards sit underneath, side by side");
        let looped = place(&[100.0; 2], &[(0, 1), (1, 0)]);
        assert_ne!(looped[0], looped[1]);
        assert_eq!(place(&[], &[]), Vec::<[f32; 2]>::new());
    }

    #[test]
    fn long_signatures_start_where_they_differ() {
        let (old, new) = trim_shared("pub fn wait_time(&mut self) -> Duration", "pub fn wait_time(&mut self, roll: f32) -> Duration");
        assert_eq!((old.as_str(), new.as_str()), ("…&mut self) -> Duration", "…&mut self, roll: f32) -> Duration"));
        assert_eq!(trim_shared("fn a()", "fn b()"), ("fn a()".into(), "fn b()".into()));
        trim_shared("fn café_au_lait(é: u8)", "fn café_au_lait(è: u8)"); // cuts between characters
    }

    const FRAME: f64 = 1.0 / 60.0;

    fn settle(rt: &mut rune::Runtime<State>) {
        for _ in 0..30 {
            rt.frame(FRAME);
        }
    }

    /// `scene` with its Map open, laid out and settled.
    fn opened(scene: fn(&mut State), view: View) -> rune::Runtime<State> {
        let mut s = State::new(crate::viewed::Viewed::in_memory());
        scene(&mut s);
        let mut rt = rune::Runtime::new(s, crate::ui::view, (1360.0, 860.0), rune::Env { system_dark: false, scale: 1.0 });
        settle(&mut rt);
        rt.state.show(view, &mut Tx::default());
        let (changes, symbols) = (rt.state.changes.clone(), rt.state.symbols.clone());
        rt.state.map.map = Some(Rc::new(crate::map::build(&changes, &symbols)));
        rt.state.map.draw(&mut Tx::default());
        rt.state.map.graph.measure_viewport([800.0, 640.0], FIT_PAD, MIN_SCALE, MAX_SCALE);
        rt.state.map.graph.fit_graph(&mut Tx::default());
        rt.invalidate();
        settle(&mut rt);
        rt
    }

    fn click(rt: &mut rune::Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key} isn't built"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(rt);
    }

    fn press(rt: &mut rune::Runtime<State>, key: rune::Key) {
        let mut tx = Tx::default();
        rt.state.on_key(&rune::KeyEvent { key, mods: rune::Mods::default() }, &mut tx);
        rt.invalidate();
        settle(rt);
    }

    fn key_in(rt: &mut rune::Runtime<State>, key: rune::Key) {
        rt.key(rune::KeyEvent { key, mods: rune::Mods::default() });
        settle(rt);
    }

    /// The label of the control with keyboard focus, which is what a screen reader says.
    fn focused_label(rt: &rune::Runtime<State>) -> Option<String> {
        let tree = rt.accessibility_tree();
        tree.nodes.iter().find(|(id, _)| *id == tree.focus).and_then(|(_, n)| n.label().map(str::to_owned))
    }

    #[test]
    fn map_ports_are_not_tab_stops() {
        let mut rt = opened(crate::fixture::linked, View::Map);
        let stops: Vec<_> = (0..150).filter_map(|_| {
            key_in(&mut rt, rune::Key::Tab);
            focused_label(&rt)
        }).collect();
        assert!(stops.iter().any(|k| k.starts_with("Show ")), "{stops:?}");
        let tree = rt.accessibility_tree();
        let ports = tree.nodes.iter().filter(|(_, n)| n.label().is_some_and(|l| l.ends_with(" port")) && !n.is_hidden()).count();
        assert_eq!(ports, 0, "screen readers skip them");
        assert!(!stops.iter().any(|l| l.ends_with(" port")), "{stops:?}");
    }

    #[test]
    fn arrows_in_the_map_move_between_controls_and_keep_the_turn() {
        for scene in [crate::fixture::linked as fn(&mut State), crate::fixture::linked_large] {
            let mut rt = opened(scene, View::Map);
            rt.on_key = Some(|s, ev, tx| s.on_key(ev, tx));
            let pages = if rt.state.map.map.as_ref().is_some_and(|m| m.cards.len() > CARD_LIMIT) {
                vec![Page::Folders, Page::Api]
            } else {
                vec![Page::Graph, Page::Api]
            };
            for page in pages {
                rt.state.show_page(page, &mut Tx::default());
                rt.invalidate();
                settle(&mut rt);
                let first = match page {
                    Page::Graph => "Show src/api/orders.rs in the diff",
                    Page::Folders => "Show links for ",
                    _ => "src/",
                };
                assert!((0..100).any(|_| {
                    key_in(&mut rt, rune::Key::Tab);
                    focused_label(&rt).is_some_and(|l| l.starts_with(first))
                }), "{first}");
                let (source, start) = (rt.state.source, focused_label(&rt));
                let mut seen = std::collections::HashSet::new();
                for _ in 0..60 {
                    key_in(&mut rt, rune::Key::Down);
                    seen.insert(focused_label(&rt));
                }
                assert!(seen.len() > 1, "arrows move: {seen:?}");
                for _ in 0..80 {
                    key_in(&mut rt, rune::Key::Up);
                }
                let top = focused_label(&rt);
                key_in(&mut rt, rune::Key::Up);
                assert_eq!(focused_label(&rt), top, "and stop at the first one, from {start:?}");
                key_in(&mut rt, rune::Key::Up);
                key_in(&mut rt, rune::Key::Left);
                assert_eq!((rt.state.source, rt.state.view()), (source, View::Map));
            }
        }
    }

    #[test]
    fn map_rows_and_headers_speak_status_counts_and_risk() {
        for (scene, page, label) in [
            (crate::fixture::linked as fn(&mut State), Page::Graph, "Show src/net/client.rs in the diff, Modified, 16 added, 3 removed, API risk"),
            (crate::fixture::linked_large, Page::Folders, "Show links for src/service_00/handler_01.rs, Modified, 3 added, 2 removed, API risk"),
        ] {
            let mut rt = opened(scene, View::Map);
            rt.state.show_page(page, &mut Tx::default());
            rt.invalidate();
            settle(&mut rt);
            let tree = rt.accessibility_tree();
            assert!(tree.nodes.iter().any(|(_, n)| n.label() == Some(label)), "{label}");
        }
    }

    #[test]
    fn a_card_highlights_the_header_after_reopening_the_diff() {
        let mut rt = opened(crate::fixture::linked, View::Map);
        click(&mut rt, "sidebar-toggle");
        let c = card(&rt, "client.rs");
        click(&mut rt, &format!("map-card-{c}"));
        assert_eq!(rt.state.view(), View::Diff);
        assert!(!rt.state.sidebar_hidden);
        assert!(rt.presented("jump-mark").is_none());
        for id in rt.core_mut().take_after_presented() {
            rt.core_mut().answer_after_presented(id, rune::PresentedOutcome::Presented(None));
        }
        settle(&mut rt);
        assert_eq!(rt.presented("jump-mark").unwrap().1, 1.0);
    }

    #[test]
    fn a_symbol_opens_its_line_in_the_diff() {
        let mut rt = opened(crate::fixture::linked, View::Map);
        let map = rt.state.map.map.clone().expect("a map");
        let c = map.cards.iter().position(|c| c.path.ends_with("client.rs")).expect("client.rs");
        let i = map.cards[c].items.iter().position(|i| i.change.old_side).expect("a removal");
        let item = map.cards[c].items[i].clone();
        click(&mut rt, &format!("map-item-{c}-{i}"));
        assert!(rt.state.view() == View::Map && rt.find("map-details").is_some(), "its details first");
        click(&mut rt, "map-details-open");
        assert!(!rt.state.map.open, "going somewhere leaves the Map");
        let (file, at) = rt.state.current_line().expect("on a line");
        assert_eq!((file, at.line, at.side), (item.patch, item.change.line, rune_kit::diff::Side::Old));
    }

    fn at(rt: &rune::Runtime<State>, file: &str, name: &str) -> At {
        let c = card(rt, file);
        let map = rt.state.map.map.as_ref().expect("a map");
        (c, map.cards[c].items.iter().position(|i| i.change.name == name).expect(name))
    }

    #[test]
    fn details_walk_from_symbol_to_symbol() {
        let mut rt = opened(crate::fixture::linked, View::Map);
        let (send, deliver) = (at(&rt, "client.rs", "Client::send_with_retry"), at(&rt, "webhooks.rs", "deliver"));
        click(&mut rt, &format!("map-item-{}-{}", send.0, send.1));
        let map = rt.state.map.map.clone().expect("a map");
        assert!(map.item(send).and_then(|i| i.doc.as_deref()).is_some_and(|d| d.starts_with("Sends `request`")));
        let i = map.about(send).used_by.iter().position(|r| r.at == Some(deliver)).expect("deliver uses it");
        click(&mut rt, &format!("map-ref-Used by-{i}"));
        assert_eq!((rt.state.map.pick, rt.state.view()), (Some(deliver), View::Map));
        let (canvas, details, head) = (rect(&rt, "map-canvas"), rect(&rt, "map-details"), rect(&rt, &format!("map-card-{}", deliver.0)));
        assert!(canvas[1] + canvas[3] <= details[1] + 0.5 && head[1] + head[3] <= details[1], "{canvas:?} {details:?} {head:?}");
        press(&mut rt, rune::Key::Escape);
        assert!(rt.state.map.pick.is_none() && rt.state.map.open, "Esc closes the details first");
    }

    #[test]
    fn local_reference_previews_without_moving_the_diff() {
        let mut rt = opened(crate::fixture::linked, View::Both);
        rt.set_viewport((960.0, 560.0), 1.0);
        let send = at(&rt, "client.rs", "Client::send_with_retry");
        let map = Rc::make_mut(rt.state.map.map.as_mut().expect("a map"));
        let i = map.about(send).used_by.len();
        map.checkout.entry(send).or_default().used_by.push(Ref {
            name: "another".into(), path: "src/other.rs".into(), line: 90, old_side: false,
            target: Target::Checkout("client.send_with_retry()".into()), link: None, at: None,
        });
        rt.state.explore(send, (6, 14, false), &mut Tx::default());
        rt.invalidate();
        settle(&mut rt);
        let before = rt.state.current_line();
        let key = format!("map-ref-Used by-{i}");
        let body = format!("map-details-{}-{}", send.0, send.1);
        let (x, y) = rt.find(&body).expect("details scroll area");
        let (_, row_y) = rt.find(&key).expect("local reference");
        // The columns stack at this width. Scroll the reference into the visible clip.
        rt.wheel(x, y, y - row_y);
        rt.click(&key);
        assert_eq!(rt.state.map.preview.as_ref(), Some(&key));
        assert_eq!(rt.state.current_line(), before);
        rt.click(&key);
        assert!(rt.state.map.preview.is_none());
    }

    #[test]
    fn beside_the_diff_a_use_goes_to_the_line_of_the_call() {
        let mut rt = opened(crate::fixture::linked, View::Both);
        let (send, deliver) = (at(&rt, "client.rs", "Client::send_with_retry"), at(&rt, "webhooks.rs", "deliver"));
        rt.state.explore(send, (6, 14, false), &mut Tx::default());
        rt.invalidate();
        settle(&mut rt);
        let map = rt.state.map.map.clone().expect("a map");
        let i = map.about(send).used_by.iter().position(|r| r.at == Some(deliver)).expect("deliver uses it");
        click(&mut rt, &format!("map-ref-Used by-{i}"));
        let (file, at) = rt.state.current_line().expect("on a line");
        assert_eq!((rt.state.changes[file].file.as_str(), at.line), ("src/api/webhooks.rs", 4), "the call, not the declaration");
        // Unchanged code has no row: the diff goes there and the details stay.
        let i = map.about(deliver).used_by.iter().position(|r| r.name == "deliver_all").expect("deliver_all");
        click(&mut rt, &format!("map-ref-Used by-{i}"));
        assert_eq!((rt.state.current_line().map(|(_, at)| at.line), rt.state.map.pick), (Some(10), Some(deliver)));
        press(&mut rt, text_key("j"));
        assert!(rt.state.map.pick.is_none(), "another file, other details");
    }

    #[test]
    fn a_focused_card_with_thousands_of_symbols_builds_only_those_in_view() {
        let n = 2000;
        let body: String = (0..n).map(|i| format!("+pub fn f_{i}() {{}}\n")).collect();
        let mut rt = opened(crate::fixture::linked, View::Map);
        let key = rt.state.diff_key().expect("a turn");
        rt.state.show_changes(key, vec![Change { file: "src/big.rs".into(), patch: format!("@@ -0,0 +1,{n} @@\n{body}").into(), additions: n, deletions: 0, status: crate::model::Status::Added, truncated: false }]);
        let (changes, symbols) = (rt.state.changes.clone(), rt.state.symbols.clone());
        rt.state.map.map = Some(Rc::new(crate::map::build(&changes, &symbols)));
        rt.state.map.set_focus(Some("src/big.rs".into()), &mut Tx::default());
        rt.state.map.graph.measure_viewport([800.0, 640.0], FIT_PAD, MIN_SCALE, MAX_SCALE);
        rt.state.map.graph.fit_graph(&mut Tx::default());
        rt.invalidate();
        settle(&mut rt);
        let built = |rt: &rune::Runtime<State>| (0..n as usize).filter(|i| rt.find(&format!("map-item-0-{i}")).is_some()).collect::<Vec<_>>();
        let first = built(&rt);
        assert!(!first.is_empty() && first.len() < 300, "built {}", first.len());
        assert_eq!(first.last(), Some(&(n as usize - 1)), "where Shift+Tab comes in");
        // Tab goes past the rows built at first.
        rt.on_key = Some(|s, ev, tx| s.on_key(ev, tx));
        for _ in 0..first.len() + 40 {
            key_in(&mut rt, rune::Key::Tab);
        }
        assert!(focused_label(&rt).is_some_and(|l| l.starts_with("src/big.rs,")), "{:?}", focused_label(&rt));
        // Panning brings in the rest.
        rt.state.map.graph.reveal_node(&"0".into(), &mut Tx::default());
        let (x, y) = rt.find("map-canvas").expect("the canvas");
        for _ in 0..10 {
            rt.wheel(x, y, -2000.0);
            settle(&mut rt);
        }
        assert_ne!(built(&rt), first);
    }

    #[test]
    fn a_picked_symbol_shows_even_when_its_card_folds_it() {
        let changes = [Change { file: "a.rs".into(), patch: format!("@@ -0,0 +1,9 @@\n{}", (0..9).map(|i| format!("+pub fn f_{i}() {{}}\n")).collect::<String>()).into(),
            additions: 9, deletions: 0, status: crate::model::Status::Added, truncated: false }];
        let map = crate::map::build(&changes, &[crate::symbols::changed_symbols("a.rs", &changes[0].patch)]);
        let folded = shown_rows(&map.cards[0], false, None).0;
        let hidden = (0..9).find(|i| !folded.contains(i)).expect("one is folded");
        let (rows, more) = shown_rows(&map.cards[0], false, Some(hidden));
        assert!(rows.contains(&hidden) && rows.len() == ROW_LIMIT && more == 3);
    }

    #[test]
    fn a_function_picked_on_the_map_is_framed_in_the_diff_then_fades() {
        for view in [View::Both, View::Map] {
            let mut rt = opened(crate::fixture::linked, view);
            rt.poll = Some(|s, _, tx| s.poll(tx));
            let map = rt.state.map.map.clone().expect("a map");
            let whole = |i: &crate::map::Item| crate::map::last_line(&rt.state.changes[i.patch], i.change.line, i.change.old_side);
            let (key, item, end) = map.cards.iter().enumerate()
                .flat_map(|(c, card)| card.items.iter().enumerate().map(move |(i, item)| (format!("map-item-{c}-{i}"), item)))
                .find_map(|(key, item)| Some((key, item, whole(item).filter(|end| *end > item.change.line + 1)?)))
                .expect("a function of several lines");
            let card = key.trim_start_matches("map-item-").split('-').next().expect("its card").to_owned();
            rt.state.map.graph.reveal_node(&card.into(), &mut Tx::default());
            rt.invalidate();
            settle(&mut rt);
            // In the Map alone its details come first, and open the diff.
            let key = if view == View::Map { click(&mut rt, &key); "map-details-open".to_owned() } else { key };
            for _ in 0..if view == View::Both { 2 } else { 1 } {
                let (x, y) = rt.find(&key).expect("on the Map");
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                rt.frame(FRAME);
                if view == View::Map {
                    for id in rt.core_mut().take_after_presented() {
                        rt.core_mut().answer_after_presented(id, rune::PresentedOutcome::Presented(None));
                    }
                }
                for _ in 0..20 { rt.frame(FRAME); }
                assert_eq!(rt.presented("jump-mark").map(|p| p.1), Some(1.0), "{view:?}");
                let rows = rt.state.jump_rows().expect("its rows");
                let at = |row: usize| rt.state.diff.row_meta(row).expect("a row");
                let line = |row: usize| if item.change.old_side { at(row).old_line } else { at(row).new_line };
                assert_eq!((line(*rows.start()), line(*rows.end())), (Some(item.change.line), Some(end)), "{view:?}");
            }
            for _ in 0..3 { settle(&mut rt); }
            assert!(rt.state.jump.is_none() && !rt.animating(), "{view:?}");
            assert!(rt.state.current_line().is_some(), "its line stays marked");
        }
    }

    #[test]
    fn a_large_change_lists_files_and_draws_the_one_you_pick() {
        let mut rt = opened(crate::fixture::linked_large, View::Map);
        assert!(rt.state.map.shown.is_empty() && rt.find("map-canvas").is_none(), "no canvas for 60 files");
        click(&mut rt, "map-page-folders");
        click(&mut rt, "map-line-1"); // below its folder
        assert_eq!(rt.state.map.shown.len(), 2, "the file and the one it uses");
        assert!(rt.find("map-canvas").is_some() && rt.state.map.open);
        press(&mut rt, rune::Key::Escape);
        assert!(rt.state.map.open && rt.state.map.focus.is_none(), "Esc goes back to all files first");
        assert_eq!(rt.state.map.page(), Some(Page::Folders), "the tab you left");
        press(&mut rt, rune::Key::Escape);
        assert!(!rt.state.map.open);
    }

    fn tile(rt: &rune::Runtime<State>, path: &str) -> String {
        let map = rt.state.map.map.as_ref().expect("a map");
        format!("overview-tile-{}", map.files.iter().position(|f| f.path == path).expect(path))
    }

    #[test]
    fn the_overview_has_every_file_and_opens_each_where_it_can() {
        let mut rt = opened(crate::fixture::mixed_large, View::Map);
        let map = rt.state.map.map.clone().expect("a map");
        assert_eq!((rt.state.map.page(), map.files.len()), (Some(Page::Overview), rt.state.changes.len()));
        assert!(map.files.len() > map.cards.len());
        // No symbols, so no card: straight to the diff, and back to the same place.
        let lock = tile(&rt, "Cargo.lock");
        click(&mut rt, &lock);
        assert_eq!(rt.state.view(), View::Diff);
        assert_eq!(rt.state.changes[rt.state.current_file()].file, "Cargo.lock");
        click(&mut rt, "map-back");
        assert_eq!((rt.state.view(), rt.state.map.page()), (View::Map, Some(Page::Overview)));
        assert!(!rt.state.map.back && rt.find(&lock).is_some());
        // A file with symbols shows its links first.
        let index = tile(&rt, "src/search/index.rs");
        click(&mut rt, &index);
        assert_eq!((rt.state.view(), rt.state.map.page()), (View::Map, Some(Page::Graph)));
        let c = card(&rt, "index.rs");
        rt.state.map.set_pick(Some((c, 0)), &mut Tx::default());
        rt.invalidate();
        settle(&mut rt);
        assert!(rt.find("map-details").is_some());
        click(&mut rt, "map-all");
        assert_eq!(rt.state.map.page(), Some(Page::Overview));
        assert!(rt.state.map.pick.is_none());
    }

    #[test]
    fn a_change_of_mostly_docs_offers_the_overview_too() {
        let change = |path: String, patch: &str| Change { file: path, patch: patch.into(), additions: 1, deletions: 0, status: Status::Added, truncated: false };
        let mut changes = vec![change("a.rs".into(), "@@ -0,0 +1 @@\n+pub fn a() {}\n")];
        let build = |changes: &[Change]| {
            let symbols: Vec<_> = changes.iter().map(|c| crate::symbols::changed_symbols(&c.file, &c.patch)).collect();
            crate::map::build(changes, &symbols)
        };
        assert_eq!(pages(&build(&changes)), [Page::Graph, Page::Api]);
        changes.extend((0..CARD_LIMIT).map(|i| change(format!("docs/{i}.md"), "@@ -0,0 +1 @@\n+Hello\n")));
        assert_eq!(pages(&build(&changes)), [Page::Graph, Page::Overview, Page::Api]);
        assert_eq!(pages(&build(&changes[1..])), [Page::Graph, Page::Api]);
        changes[0].file = "a.txt".into();
        assert_eq!(pages(&build(&changes)), [Page::Overview, Page::Api]);
    }

    #[test]
    fn the_api_review_lists_only_breaking_changes_and_jumps_to_their_side() {
        for view in [View::Map, View::Both] {
            let mut rt = opened(crate::fixture::linked, view);
            press(&mut rt, text_key("A"));
            assert_eq!(rt.state.map.page(), Some(Page::Api));
            let map = rt.state.map.map.clone().expect("a map");
            let risky: Vec<At> = map.cards.iter().enumerate()
                .flat_map(|(c, card)| card.items.iter().enumerate().filter(|(_, i)| i.change.breaking()).map(move |(i, _)| (c, i))).collect();
            assert!(!risky.is_empty() && map.cards.iter().map(|c| c.items.len()).sum::<usize>() > risky.len());
            for old_side in [true, false] {
                let at = *risky.iter().find(|&&at| map.item(at).is_some_and(|i| i.change.old_side == old_side)).expect("one of each");
                let row = format!("api-{}-{}", at.0, at.1);
                click(&mut rt, &row);
                let item = map.item(at).expect("its item");
                let (file, line) = rt.state.current_line().expect("on a line");
                assert_eq!((file, line.line, line.side == Side::Old), (item.patch, item.change.line, old_side));
                assert_eq!(rt.state.view(), if view == View::Map { View::Diff } else { View::Both });
                if view == View::Map {
                    press(&mut rt, rune::Key::Escape);
                    assert_eq!(rt.state.view(), View::Map);
                }
                assert!(rt.state.map.is_api() && rt.find(&row).is_some(), "still where you were in the list");
            }
        }
    }

    #[test]
    fn cards_say_what_happened_and_which_links_are_new_or_gone() {
        let rt = opened(crate::fixture::linked, View::Map);
        let map = rt.state.map.map.clone().expect("a map");
        let on = |file: &str| evidence(&map, card(&rt, file), true);
        let words = |e: &Evidence| e.links.iter().map(|l| format!("{} {}", l.words(), l.name)).collect::<Vec<_>>();
        assert_eq!(on("legacy.rs").summary, "File removed");
        assert_eq!(words(&on("legacy.rs")), ["No longer used by deliver"]);
        let hooks = on("webhooks.rs");
        assert!(words(&hooks).contains(&"No longer uses sleep_fixed".to_owned()), "{hooks:?}");
        assert!(words(&hooks).iter().any(|w| w.starts_with("Now uses") && w.ends_with("send_with_retry")), "{hooks:?}");
        let (gone, now) = (hooks.links.iter().find(|l| l.link == Link::Removed).unwrap(), hooks.links.iter().find(|l| l.link == Link::Added).unwrap());
        assert!(gone.to.2 && !now.to.2, "a dropped use is on the old side");
    }

    #[test]
    fn m_and_shift_m_do_different_things_and_v_waits() {
        let mut s = State::new(crate::viewed::Viewed::in_memory());
        crate::fixture::linked(&mut s);
        assert!(!s.map.open, "the diff comes first");
        let key = |s: &mut State, t: &str| s.on_key(&rune::KeyEvent { key: rune::Key::Text(t.into()), mods: rune::Mods::default() }, &mut Tx::default());
        key(&mut s, "M");
        assert!(s.symbol_map && !s.map.open);
        key(&mut s, "m");
        assert!(s.symbol_map && s.map.open);
        key(&mut s, "v");
        assert_eq!(s.viewed_count(), 0, "nothing to mark while the diff is out of sight");
        key(&mut s, "m");
        assert!(!s.map.open);
    }

    fn card(rt: &rune::Runtime<State>, name: &str) -> usize {
        rt.state.map.map.as_ref().expect("a map").cards.iter().position(|c| c.path.ends_with(name)).expect(name)
    }

    fn rect(rt: &rune::Runtime<State>, key: &str) -> [f32; 4] {
        rt.presented(key).unwrap_or_else(|| panic!("{key} isn't shown")).0
    }

    fn text_key(t: &str) -> rune::Key {
        rune::Key::Text(t.into())
    }

    #[test]
    fn both_shows_the_map_and_a_diff_of_at_least_its_minimum() {
        let rt = opened(crate::fixture::linked, View::Both);
        let (map, diff) = (rect(&rt, "map"), rect(&rt, "diff-side"));
        assert!(map[0] + map[2] <= diff[0] && map[2] >= size::MAP_MIN_W && diff[2] >= size::DIFF_MIN_W, "{map:?} {diff:?}");
        assert_eq!(map[1], diff[1], "side by side");
        // The app's smallest window with Changes at its smallest.
        let narrow = split([960.0 - 252.0, 428.0], 0.6);
        assert!(narrow.stacked && narrow.map >= size::STACK_MIN_H && 428.0 - size::HANDLE - narrow.map >= size::STACK_MIN_H);
        assert!(!split([812.0, 700.0], 0.0).stacked && split([811.0, 700.0], 0.0).stacked);
        for share in [0.0, 1.0] {
            let s = split([1048.0, 700.0], share);
            assert!(s.map >= size::MAP_MIN_W && 1048.0 - size::HANDLE - s.map >= size::DIFF_MIN_W);
        }
    }

    #[test]
    fn beside_the_diff_a_symbol_moves_both_and_the_map_stays() {
        let mut rt = opened(crate::fixture::linked, View::Both);
        let c = card(&rt, "client.rs");
        let map = rt.state.map.map.clone().expect("a map");
        let i = map.cards[c].items.iter().position(|i| i.change.old_side).expect("a removal");
        rt.state.map.graph.reveal_node(&c.to_string().into(), &mut Tx::default());
        rt.invalidate();
        settle(&mut rt);
        click(&mut rt, &format!("map-item-{c}-{i}"));
        assert_eq!(rt.state.view(), View::Both);
        let (file, at) = rt.state.current_line().expect("on a line");
        assert_eq!((file, at.line), (map.cards[c].items[i].patch, map.cards[c].items[i].change.line));
        assert!(is_here(&map.cards[c].items[i], Some((file, Some(at)))), "marked on the Map");
    }

    #[test]
    fn the_map_pans_when_you_go_somewhere_and_not_when_you_scroll() {
        let mut rt = opened(crate::fixture::linked, View::Both);
        let c = card(&rt, "budget.rs");
        let patch = rt.state.map.map.as_ref().expect("a map").cards[c].patch;
        rt.state.map.graph.reveal_node(&card(&rt, "orders.rs").to_string().into(), &mut Tx::default());
        while rt.state.current_file() != patch {
            press(&mut rt, text_key("j"));
        }
        let (head, map) = (rect(&rt, &format!("map-card-{c}")), rect(&rt, "map-canvas"));
        assert!(head[0] >= map[0] && head[0] + head[2] <= map[0] + map[2] + 0.5, "{head:?} inside {map:?}");
        let camera = rt.state.map.graph.world_to_screen([0.0, 0.0]);
        let side = rect(&rt, "diff-side");
        for dy in [100_000.0, -100_000.0] {
            rt.wheel(side[0] + 200.0, side[1] + 200.0, dy);
            settle(&mut rt);
        }
        assert_eq!(rt.state.map.graph.world_to_screen([0.0, 0.0]), camera);
    }

    #[test]
    fn resizing_keeps_the_focused_file_when_the_diff_is_elsewhere() {
        let mut rt = opened(crate::fixture::linked_large, View::Both);
        let path = rt.state.changes[1].file.clone();
        rt.state.map.set_focus(Some(path.clone()), &mut Tx::default());
        rt.invalidate();
        settle(&mut rt);
        assert_eq!(rt.state.current_file(), 0);
        click(&mut rt, "sidebar-toggle");
        for id in rt.core_mut().take_after_presented() {
            rt.core_mut().answer_after_presented(id, rune::PresentedOutcome::Presented(None));
        }
        settle(&mut rt);
        assert!(rt.state.sidebar_hidden);
        assert_eq!(rt.state.map.focus.as_deref(), Some(path.as_str()));
    }

    #[test]
    fn focusing_an_unrelated_card_clears_the_details() {
        let mut rt = opened(crate::fixture::linked_large, View::Map);
        let path = rt.state.changes[1].file.clone();
        rt.state.map.set_focus(Some(rt.state.changes[0].file.clone()), &mut Tx::default());
        let c = rt.state.map.shown[0];
        rt.state.map.set_pick(Some((c, 0)), &mut Tx::default());
        assert!(rt.state.map.pick.is_some());
        rt.state.map.set_focus(Some(path), &mut Tx::default());
        assert!(!rt.state.map.shown.contains(&c));
        assert!(rt.state.map.pick.is_none());
    }

    #[test]
    fn a_changes_symbol_jump_reveals_its_file_without_leaving_a_hidden_selection() {
        for page in [Page::Overview, Page::Folders] {
            let mut rt = opened(crate::fixture::linked_large, View::Both);
            let path = &rt.state.changes[59].file;
            let (list, entry) = if page == Page::Overview {
                ("map-overview", tile(&rt, path))
            } else {
                let c = card(&rt, "handler_59.rs");
                let map = rt.state.map.map.as_ref().unwrap();
                let line = list_lines(map).iter().position(|l| matches!(l, Line::File(at) if *at == c)).unwrap();
                click(&mut rt, "map-page-folders");
                ("map-list", format!("map-line-{line}"))
            };
            let visible = |rt: &rune::Runtime<State>| {
                let [_, top, _, height] = rect(rt, list);
                rt.presented(&entry).is_some_and(|([_, y, _, h], _)| y >= top && y + h <= top + height)
            };
            assert!(!visible(&rt), "the file starts outside {page:?}");
            press(&mut rt, text_key("M"));
            let (x, y) = rt.find("file-list-None").unwrap();
            rt.wheel(x, y, -1_000_000.0);
            settle(&mut rt);
            click(&mut rt, "symbol-59-0");
            assert_eq!(rt.state.current_line().map(|(file, _)| file), Some(59));
            assert_eq!(rt.state.map.page(), Some(page));
            assert!(rt.state.map.pick.is_none());
            assert!(visible(&rt), "the file is visible in {page:?}");
            press(&mut rt, rune::Key::Escape);
            assert_eq!(rt.state.view(), View::Diff);
        }
    }

    #[test]
    fn the_first_overview_opens_at_the_current_file() {
        let mut s = State::new(crate::viewed::Viewed::in_memory());
        crate::fixture::linked_large(&mut s);
        let mut rt = rune::Runtime::new(s, crate::ui::view, (960.0, 560.0), rune::Env { system_dark: false, scale: 1.0 });
        settle(&mut rt);
        for _ in 0..48 {
            click(&mut rt, "next-file");
        }
        assert_eq!(rt.state.current_file(), 48);
        click(&mut rt, "view-map");
        assert!(rt.state.map.map.is_none());
        for _ in 0..3 {
            settle(&mut rt);
        }
        rt.poll = Some(|s, _, tx| s.poll(tx));
        let start = std::time::Instant::now();
        while rt.state.map.map.is_none() {
            assert!(start.elapsed().as_secs() < 5, "map did not load");
            rt.frame(FRAME);
            std::thread::yield_now();
        }
        settle(&mut rt);
        let tile = tile(&rt, &rt.state.changes[48].file);
        let [_, y, _, h] = rect(&rt, &tile);
        let [_, top, _, height] = rect(&rt, "map-overview");
        assert!(y >= top && y + h <= top + height);
    }

    #[test]
    fn stale_map_rows_cannot_jump_to_a_replacement_patch() {
        let mut rt = opened(crate::fixture::linked, View::Both);
        let (c, i) = at(&rt, "client.rs", "Client::send_with_retry");
        let patch = rt.state.map.map.as_ref().unwrap().cards[c].items[i].patch;
        let mut changes = rt.state.changes.clone();
        changes.swap(0, patch);
        rt.state.show_changes(rt.state.diff_key().unwrap(), changes);
        rt.state.map.graph.reveal_node(&c.to_string().into(), &mut Tx::default());
        rt.invalidate();
        settle(&mut rt);
        click(&mut rt, &format!("map-item-{c}-{i}"));
        assert!(rt.state.current_line().is_none(), "the stale symbol location must not be used");
        click(&mut rt, &format!("map-card-{c}"));
        assert_eq!(rt.state.changes[rt.state.current_file()].file, "src/net/client.rs");
        let (_, removed) = at(&rt, "client.rs", "Client::send_once");
        press(&mut rt, text_key("A"));
        click(&mut rt, &format!("api-{c}-{removed}"));
        assert!(rt.state.current_line().is_none(), "the API review must not use a stale location either");
    }

    #[test]
    fn stale_overview_tiles_keep_viewed_with_the_right_file() {
        let mut rt = opened(crate::fixture::linked_large, View::Map);
        let mut changes = rt.state.changes.clone();
        changes.swap(0, 1);
        rt.state.show_changes(rt.state.diff_key().unwrap(), changes);
        rt.state.mark_viewed_quietly(0);
        rt.invalidate();
        settle(&mut rt);
        let tree = rt.accessibility_tree();
        let viewed: Vec<_> = tree.nodes.iter().filter_map(|(_, node)| node.label())
            .filter(|label| label.ends_with(", viewed")).collect();
        // Its tile, and its row in Changes.
        assert_eq!(viewed, ["src/service_00/handler_01.rs, Modified, 3 added, 2 removed, API risk, viewed"; 2]);
    }

    #[test]
    fn a_large_change_beside_the_diff_opens_the_file_you_pick_and_follows_you() {
        let mut rt = opened(crate::fixture::linked_large, View::Both);
        click(&mut rt, "overview-tile-1");
        assert_eq!((rt.state.view(), rt.state.current_file()), (View::Both, 1));
        assert_eq!(rt.presented("jump-mark").unwrap().1, 1.0);
        assert!(rt.state.map.focus.as_deref().is_some_and(|p| p.ends_with("handler_01.rs")));
        press(&mut rt, text_key("j"));
        assert!(rt.state.map.focus.as_deref().is_some_and(|p| p.ends_with("handler_02.rs")), "{:?}", rt.state.map.focus);
    }

    #[test]
    fn switching_views_keeps_your_place_in_the_diff() {
        let mut rt = opened(crate::fixture::linked_large, View::Diff);
        click(&mut rt, "file-9-src/service_01/handler_09.rs");
        for _ in 0..3 {
            click(&mut rt, "next-file");
        }
        let on_screen = |rt: &rune::Runtime<State>| -> std::collections::BTreeSet<usize> {
            rt.state.diff.visible_rows().into_iter().filter_map(|r| rt.state.diff.row_meta(r)).map(|m| m.file).collect()
        };
        assert!(on_screen(&rt).contains(&12) && !on_screen(&rt).contains(&0));
        for (key, view) in [("\\", View::Both), ("\\", View::Map), ("m", View::Diff), ("m", View::Map), ("\\", View::Both), ("m", View::Diff), ("m", View::Both)] {
            press(&mut rt, text_key(key));
            assert_eq!(rt.state.view(), view, "after {key}");
            assert!(rt.presented("jump-mark").is_none());
            assert_eq!(rt.state.current_file(), 12, "after {key}");
            if view != View::Map {
                assert!(on_screen(&rt).contains(&12), "after {key}: {:?}", on_screen(&rt));
            }
        }
        press(&mut rt, rune::Key::Escape);
        assert_eq!(rt.state.view(), View::Diff);
    }

    #[test]
    fn activity_details_take_the_diffs_half() {
        let mut rt = opened(crate::fixture::linked, View::Both);
        press(&mut rt, text_key("o"));
        let (map, details) = (rect(&rt, "map"), rect(&rt, "activity-preview"));
        assert!(map[0] + map[2] <= details[0] && details[2] >= size::DIFF_MIN_W, "{map:?} {details:?}");
        press(&mut rt, rune::Key::Escape);
        assert!(rt.state.view() == View::Both && rt.presented("activity-preview").is_none());
        // Alone, the Map gives way to them.
        press(&mut rt, text_key("\\"));
        press(&mut rt, text_key("o"));
        assert!(rt.presented("map").is_none_or(|p| p.0[2] == 0.0) || rt.find("map").is_none());
    }

    #[test]
    fn the_sidebar_toggle_only_hides_activity_and_changes_and_diff_reopens_them() {
        let mut rt = opened(crate::fixture::linked, View::Both);
        let width = rect(&rt, "list-pane")[2];
        let review_width = rect(&rt, "diff-pane")[2];
        click(&mut rt, "sidebar-toggle");
        assert!(rt.state.sidebar_hidden);
        assert_eq!(rt.state.view(), View::Both);
        assert!(rect(&rt, "diff-pane")[2] > review_width + width);
        for key in ["activity", "files", "changes-resize", "sessions-pane"] {
            assert!(rt.presented(key).is_none_or(|p| p.0[2] == 0.0), "{key}");
        }
        assert!(rt.find("session-picker-button").is_some());
        click(&mut rt, "view-map");
        assert_eq!(rt.state.view(), View::Map);
        assert!(rt.state.sidebar_hidden);
        click(&mut rt, "view-diff");
        assert_eq!(rt.state.view(), View::Diff);
        assert_eq!(rect(&rt, "list-pane")[2], width);
        press(&mut rt, text_key("b"));
        click(&mut rt, "next-file");
        assert!(rt.state.sidebar_hidden, "b still hides the sidebar, even while reading a diff");
        assert_eq!(rt.state.current_file(), 1);
    }

    #[test]
    fn the_separator_drags_and_stops_at_the_minimum() {
        let mut rt = opened(crate::fixture::linked, View::Both);
        let before = rect(&rt, "map")[2];
        for (dx, want) in [(-60.0, before - 60.0), (-5_000.0, size::MAP_MIN_W)] {
            let (x, y) = rt.find("map-resize").expect("the separator");
            rt.pointer_down(x, y);
            rt.pointer_move(x + dx / 2.0, y);
            rt.pointer_move(x + dx, y);
            rt.pointer_up(x + dx, y);
            settle(&mut rt);
            assert!((rect(&rt, "map")[2] - want).abs() <= 1.0, "{} for {want}", rect(&rt, "map")[2]);
        }
    }
}
