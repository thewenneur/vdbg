//! The window of `vsim` without `-c`: the signals of the design, their waveforms, and a
//! Tcl shell that runs the same commands and scripts as the command line.
//!
//! The session runs on a thread of its own and knows nothing of the window: it takes
//! command lines from a channel and tells what happens through `rt::note`. The waveforms
//! come from the store that the kernel fills (`wave.rs`), of which each frame reads what
//! it shows and no more: the window stays as fast on a long run as on a short one, also
//! while the run is going on.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, mpsc};

use eframe::egui;

use crate::rt::{self, Kind, Note};
use crate::wave::{Seg, Store};
use vfl_doc::block::{Block, Diagram, STUB_LENGTH};

/// A value as shown: one bit or a literal as it is, more bits in hexadecimal.
/// In a radix (`binary`, `decimal`...) when one was chosen for the signal.
fn shown(store: &Store, sig: usize, value: &[u8], radix: Option<&str>) -> String {
    let sig = &store.sigs[sig];
    // A fixed-point vector (`sfixed(3 downto -4)`): its bits below index 0 are a fraction.
    let right = sig.left - sig.len as i64 + 1;
    let fraction = match sig.kind == Kind::Logic && sig.down && right < 0 {
        true => right.unsigned_abs() as usize,
        false => 0,
    };
    let radix = radix.unwrap_or(match sig.kind {
        Kind::Logic if fraction > 0 && sig.signed => "decimal",
        Kind::Logic if fraction > 0 => "unsigned",
        Kind::Logic if sig.len > 1 => "hex",
        _ => "symbolic",
    });
    // No more than a cell or a trace has room for: a memory is thousands of digits.
    let value = &value[..value.len().min(if radix == "hex" { 256 } else { 64 })];
    let text = rt::value_text(&sig.kind, value, radix, &store.enums);
    if value.len() < sig.len {
        return text + "...";
    }
    match radix {
        _ if fraction == 0 => text,
        "binary" if fraction < text.len() => format!(
            "{}.{}",
            &text[..text.len() - fraction],
            &text[text.len() - fraction..]
        ),
        // shortcut: through f64, exact up to 53 bits; enough for what a wave shows.
        "decimal" | "unsigned" => match text.parse::<i128>() {
            Ok(n) => format!("{}", n as f64 / (fraction as f64).exp2()),
            Err(_) => text,
        },
        _ => text,
    }
}

/// A time in the unit that reads best: `7.5 ms`, `216 ns`.
fn time_text(fs: u64) -> String {
    time_in(fs, None)
}

/// The lines of the transcript that the window keeps.
const MOST_LINES: usize = 1_000_000;

const UNITS: [&str; 6] = ["fs", "ps", "ns", "us", "ms", "s"];

/// A time in the unit given (an index of `UNITS`), or in the one that suits it.
fn time_in(fs: u64, unit: Option<usize>) -> String {
    let units = UNITS;
    let unit = unit.unwrap_or((fs.max(1).ilog10() / 3).min(5) as usize);
    let value = format!("{:.3}", fs as f64 / 1000f64.powi(unit as i32));
    let value = value.trim_end_matches('0').trim_end_matches('.');
    format!("{value} {}", units[unit])
}

/// The signals that `add wave` names: a path from the root or from the top, any case,
/// with `*` for all the signals of a scope.
fn find(store: &Store, name: &str) -> Vec<usize> {
    let name = name.strip_prefix("sim:").unwrap_or(name);
    let name = name.trim_start_matches('/');
    let top = store.sigs.first();
    let top = top.map_or("", |s| s.name.split('/').nth(1).unwrap_or(""));
    // As written, where a dot is before the element of a record; then with the dots of a
    // hierarchical name of Verilog.
    let slashes = name.replace('.', "/");
    let wanted = [
        format!("/{name}"),
        format!("/{top}/{name}"),
        format!("/{slashes}"),
        format!("/{top}/{slashes}"),
    ];
    let is = |path: &str, wanted: &str| match wanted.strip_suffix('*') {
        Some(scope) => {
            let leaf = path.get(scope.len()..).filter(|_| {
                path.get(..scope.len())
                    .is_some_and(|p| p.eq_ignore_ascii_case(scope))
            });
            leaf.is_some_and(|leaf| !leaf.contains('/'))
        }
        // The signal, or the elements of a record or of an array of this name.
        None => {
            let rest = path.get(wanted.len()..).filter(|_| {
                path.get(..wanted.len())
                    .is_some_and(|p| p.eq_ignore_ascii_case(wanted))
            });
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '(']))
        }
    };
    let found = |wanted: &String| -> Vec<usize> {
        let sigs = store.sigs.iter().enumerate();
        sigs.filter(|(_, s)| is(&s.name, wanted))
            .map(|(i, _)| i)
            .collect()
    };
    wanted
        .iter()
        .map(found)
        .find(|f| !f.is_empty())
        .unwrap_or_default()
}

/// A scope of the design, in the order of the tree: its path, how deep it is, its signals,
/// and whether scopes follow that are inside it.
struct Scope {
    path: String,
    depth: usize,
    sigs: Vec<usize>,
    parent: bool,
}

/// The scopes that have signals, and those around them.
fn scopes(store: &Store) -> Vec<Scope> {
    // By the names along the path, so that a scope is followed by what is inside it.
    let mut found: std::collections::BTreeMap<Vec<&str>, Vec<usize>> = Default::default();
    for (i, sig) in store.sigs.iter().enumerate() {
        let mut names: Vec<&str> = sig.name.split('/').filter(|n| !n.is_empty()).collect();
        names.pop();
        for outer in 1..names.len() {
            found.entry(names[..outer].to_vec()).or_default();
        }
        found.entry(names).or_default().push(i);
    }
    let scope = |(names, sigs): (Vec<&str>, Vec<usize>)| Scope {
        path: format!("/{}", names.join("/")),
        depth: names.len().saturating_sub(1),
        sigs,
        parent: false,
    };
    let mut scopes: Vec<Scope> = found.into_iter().map(scope).collect();
    for i in 1..scopes.len() {
        scopes[i - 1].parent = scopes[i].depth > scopes[i - 1].depth;
    }
    scopes
}

/// The file and the line that a line of the transcript ends with: `... File: <file>(<line>)`,
/// or `   Driver <process> <file>(<line>)` as `drivers` and `readers` answer.
fn source_line(line: &str) -> Option<(&str, usize)> {
    let answer = line.strip_prefix("# ").unwrap_or(line);
    let traced = answer.strip_prefix("   Driver ");
    let traced = traced.or(answer.strip_prefix("   Process "));
    let place = match traced {
        Some(traced) => traced.split_once(' ')?.1,
        None => line.rsplit_once(" File: ")?.1,
    };
    let (file, number) = place.rsplit_once('(')?;
    Some((file, number.strip_suffix(')')?.parse().ok()?))
}

/// The wave setup as a script, which `do` also reads: an `add wave` for each signal.
fn setup_text(paths: &[String]) -> String {
    paths.iter().map(|p| format!("add wave {p}\n")).collect()
}

fn setup_paths(text: &str) -> Vec<String> {
    let lines = text
        .lines()
        .filter_map(|l| l.trim().strip_prefix("add wave "));
    lines.map(|path| path.trim().to_string()).collect()
}

/// The times at the left and at the right of a view, and the time of a point.
type View = (u64, u64, u64);

/// The times, from and to, where a signal differs from the run it is compared with.
type Differ = Arc<Vec<(u64, u64)>>;

/// Where two recordings of a signal differ, as times from and to: `ours` and `theirs` are
/// all the changes of each, in order, and `end` is where the shorter recording stops.
fn differences(ours: &[Seg], theirs: &[Seg], end: u64) -> Vec<(u64, u64)> {
    let mut times: Vec<u64> = ours.iter().chain(theirs).map(|seg| seg.time).collect();
    times.sort_unstable();
    times.dedup();
    fn at(segs: &[Seg], time: u64) -> Option<&[u8]> {
        let before = segs.partition_point(|seg| seg.time <= time);
        segs[before.checked_sub(1)?].value.as_deref()
    }
    let mut out: Vec<(u64, u64)> = vec![];
    for (i, &time) in times.iter().enumerate().filter(|(_, time)| **time < end) {
        let until = times.get(i + 1).copied().unwrap_or(end).min(end);
        if at(ours, time) != at(theirs, time) {
            match out.last_mut() {
                Some(last) if last.1 == time => last.1 = until,
                _ => out.push((time, until)),
            }
        }
    }
    out
}

/// The times `from..=to` in parts, each from and to, cut at the marks of the signals that
/// are read: a part holds a bounded number of their changes.
fn parts(mut marks: Vec<u64>, from: u64, to: u64) -> Vec<(u64, u64)> {
    if from > to {
        return vec![];
    }
    marks.retain(|m| *m > from && *m <= to);
    marks.sort_unstable();
    marks.dedup();
    let starts = [from].into_iter().chain(marks.iter().copied());
    starts
        .zip(marks.iter().map(|m| m - 1).chain([to]))
        .collect()
}

/// Where a signal differs from the same one of another run, until `end`. Read part by
/// part, on a thread of its own: a clock of a long run has millions of changes.
fn compare(ours: &Store, sig: usize, theirs: &Store, other: usize, end: u64) -> Vec<(u64, u64)> {
    let mut marks = ours.marks(sig);
    marks.extend(theirs.marks(other));
    let mut out: Vec<(u64, u64)> = vec![];
    for (from, to) in parts(marks, 0, end.saturating_sub(1)) {
        // The value a part starts with is from before it.
        let read = |store: &Store, sig| {
            let mut segs = store.window(sig, from, to, 1);
            if let Some(first) = segs.first_mut() {
                first.time = first.time.max(from);
            }
            segs
        };
        for (a, b) in differences(&read(ours, sig), &read(theirs, other), (to + 1).min(end)) {
            match out.last_mut() {
                Some(last) if last.1 == a => last.1 = b,
                _ => out.push((a, b)),
            }
        }
    }
    out
}

/// How often an enumeration signal went from a value to another until `now`, and the
/// values it took. Read part by part, as `compare`.
fn steps(store: &Store, sig: usize, now: u64) -> Steps {
    let (mut steps, mut reached, mut last) = (HashMap::new(), HashSet::new(), None);
    for (from, to) in parts(store.marks(sig), 0, now) {
        let segs = store.window(sig, from, to, 1);
        for &state in segs.iter().filter_map(|seg| seg.value.as_ref()?.first()) {
            match last.replace(state) {
                Some(before) if before == state => {}
                Some(before) => *steps.entry((before, state)).or_default() += 1,
                None => {}
            }
            reached.insert(state);
        }
    }
    (steps, reached)
}

/// What the session thread leaves for the window.
#[derive(Default)]
struct Shared {
    notes: Vec<Note>,
    /// The session ended with this code.
    code: Option<u8>,
}

/// A pane of the window: one of the tabs at the bottom, or one of the three above them.
#[derive(PartialEq, Clone, Copy, Debug)]
enum Tab {
    Shell,
    Script,
    Source,
    List,
    Fsm,
    Library,
    Locals,
    Memory,
    Architecture,
    Design,
    Objects,
    Waves,
}

/// The tabs at the bottom, in their order, with their titles.
const TABS: [(Tab, &str); 9] = [
    (Tab::Shell, "Tcl shell"),
    (Tab::Script, "Script"),
    (Tab::Source, "Source"),
    (Tab::List, "List"),
    (Tab::Fsm, "FSM"),
    (Tab::Library, "Library"),
    (Tab::Locals, "Locals"),
    (Tab::Memory, "Memory"),
    (Tab::Architecture, "Architecture"),
];

/// The height of a row of traces for the next frame. With `fill`, the `units` rows that
/// were drawn `tall` high in `drawn` points share the `room` there is, between the height
/// that was set and six times it: taller than that, a lone signal is harder to read.
fn filling(fill: bool, set: f32, tall: f32, units: f32, drawn: f32, room: f32) -> f32 {
    if !fill || units <= 0.0 {
        return set;
    }
    // What is not rows of traces: the dividers and the space between rows.
    let other = drawn - units * tall;
    ((room - other) / units).floor().clamp(set, 6.0 * set)
}

/// The time a cursor set at `at` takes: the nearest of the changes around it when that one
/// is within `reach`.
fn snapped(at: u64, edges: [Option<u64>; 2], reach: u64) -> u64 {
    let near = edges.into_iter().flatten().min_by_key(|e| e.abs_diff(at));
    near.filter(|e| e.abs_diff(at) <= reach).unwrap_or(at)
}

/// A file chosen in the file chooser of the system: one there, or (`save`) one to write.
/// shortcut: the window waits while the chooser is open, which is fine while nothing
/// runs; make it asynchronous if files must be chosen during a run.
fn chosen_file(title: &str, (kind, ends): (&str, &[&str]), save: bool) -> Option<String> {
    let dialog = rfd::FileDialog::new()
        .set_title(title)
        .add_filter(kind, ends)
        .add_filter("All files", &["*"]);
    let chosen = if save {
        dialog.save_file()
    } else {
        dialog.pick_file()
    }?;
    Some(chosen.to_string_lossy().into_owned())
}

fn script_file() -> Option<String> {
    chosen_file("Run a script", ("Scripts", &["tcl", "do"]), false)
}

/// The files `mem load` reads and `mem save` writes.
const MEMORY_FILES: (&str, &[&str]) = ("Memory files", &["hex", "mif", "mem", "bin", "ihex"]);

/// What a button drawn as a picture shows.
#[derive(Clone, Copy)]
enum Icon {
    Run,
    RunAll,
    Continue,
    Step,
    StepOver,
    Restart,
    Break,
    ZoomIn,
    ZoomOut,
    Fit,
    Up,
    Script,
    /// The change of a signal before the cursor (`false`) or after it.
    Edge(bool),
    /// The difference with the other run before the cursor or after it.
    Diff(bool),
    Detach,
    Attach,
}

/// A button drawn as a picture, in the colours of the theme; `what` names it under the
/// pointer and to a screen reader. Drawn, not written: the font has few symbols.
fn icon(ui: &mut egui::Ui, icon: Icon, what: &str) -> egui::Response {
    let side = ui.spacing().interact_size.y;
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(side + 6.0, side), egui::Sense::click());
    let button = egui::Role::Button;
    response.widget_info(|| egui::WidgetInfo::labeled(button, true, what));
    let look = ui.style().interact(&response);
    let (ink, radius) = (look.fg_stroke.color, look.corner_radius);
    let painter = ui.painter();
    painter.rect(
        rect,
        radius,
        look.weak_bg_fill,
        look.bg_stroke,
        egui::StrokeKind::Inside,
    );
    // The pictures are drawn in a square from -1 to 1.
    let unit = side * 0.27;
    let at = |x: f32, y: f32| rect.center() + egui::vec2(x, y) * unit;
    let pen = egui::Stroke::new(1.5, ink);
    let line = |points: &[(f32, f32)]| {
        let points = points.iter().map(|p| at(p.0, p.1)).collect();
        painter.add(egui::Shape::line(points, pen));
    };
    let full = |points: &[(f32, f32)]| {
        let points = points.iter().map(|p| at(p.0, p.1)).collect();
        painter.add(egui::Shape::convex_polygon(points, ink, egui::Stroke::NONE));
    };
    // A triangle that points right, from `x` to `x + wide`.
    let play = |x: f32, wide: f32| full(&[(x, -0.9), (x + wide, 0.0), (x, 0.9)]);
    // A magnifying glass, for both zooms.
    let glass = || {
        painter.circle_stroke(at(-0.2, -0.2), 0.75 * unit, pen);
        line(&[(0.35, 0.35), (1.0, 1.0)]);
        line(&[(-0.55, -0.2), (0.15, -0.2)]);
    };
    // `<` or `>` at the side the search goes to.
    let chevron = |after: bool| {
        let s = if after { 1.0 } else { -1.0 };
        line(&[(0.5 * s, -0.6), (1.0 * s, 0.0), (0.5 * s, 0.6)]);
    };
    match icon {
        Icon::Run => play(-0.7, 1.6),
        Icon::RunAll => {
            play(-1.0, 1.0);
            play(0.0, 1.0);
        }
        Icon::Continue => {
            line(&[(-0.9, -0.9), (-0.9, 0.9)]);
            play(-0.4, 1.4);
        }
        Icon::Step => {
            line(&[(0.0, -1.0), (0.0, 0.3)]);
            full(&[(-0.5, -0.1), (0.5, -0.1), (0.0, 0.5)]);
            line(&[(-0.8, 0.95), (0.8, 0.95)]);
        }
        Icon::StepOver => {
            line(&[
                (-0.9, 0.2),
                (-0.6, -0.5),
                (0.0, -0.8),
                (0.6, -0.5),
                (0.9, 0.2),
            ]);
            full(&[(0.45, 0.0), (1.2, -0.1), (0.9, 0.55)]);
            painter.circle_filled(at(0.0, 0.75), 0.25 * unit, ink);
        }
        Icon::Restart => {
            // Most of a circle, and the head of its arrow.
            let turn = |step: i32| {
                let angle = (40.0 + 28.0 * step as f32).to_radians();
                (0.85 * angle.cos(), -0.85 * angle.sin())
            };
            line(&(0..=10).map(turn).collect::<Vec<_>>());
            full(&[(0.25, -0.75), (1.05, -1.0), (0.95, -0.15)]);
        }
        Icon::Break => full(&[(-0.75, -0.75), (0.75, -0.75), (0.75, 0.75), (-0.75, 0.75)]),
        Icon::ZoomIn => {
            glass();
            line(&[(-0.2, -0.55), (-0.2, 0.15)]);
        }
        Icon::ZoomOut => glass(),
        Icon::Script => {
            // A page, and the triangle of Run on it.
            line(&[
                (-0.8, -1.0),
                (0.8, -1.0),
                (0.8, 1.0),
                (-0.8, 1.0),
                (-0.8, -1.0),
            ]);
            full(&[(-0.3, -0.5), (-0.3, 0.5), (0.45, 0.0)]);
        }
        Icon::Up => {
            line(&[(0.0, 0.9), (0.0, -0.2)]);
            full(&[(0.0, -1.0), (-0.8, 0.0), (0.8, 0.0)]);
        }
        Icon::Fit => {
            line(&[(-1.0, -0.8), (-1.0, 0.8)]);
            line(&[(1.0, -0.8), (1.0, 0.8)]);
            line(&[(-0.7, 0.0), (0.7, 0.0)]);
            line(&[(-0.3, -0.4), (-0.7, 0.0), (-0.3, 0.4)]);
            line(&[(0.3, -0.4), (0.7, 0.0), (0.3, 0.4)]);
        }
        Icon::Edge(after) => {
            // A rising edge beside the chevron.
            let s = if after { -1.0 } else { 1.0 };
            line(&[
                (1.0 * s, -0.7),
                (0.4 * s, -0.7),
                (0.4 * s, 0.7),
                (-0.3 * s, 0.7),
            ]);
            chevron(after);
        }
        Icon::Diff(after) => {
            // The sign of "not equal" beside the chevron.
            let s = if after { -1.0 } else { 1.0 };
            line(&[(0.1 * s, -0.3), (1.0 * s, -0.3)]);
            line(&[(0.1 * s, 0.3), (1.0 * s, 0.3)]);
            line(&[(0.75 * s, -0.75), (0.35 * s, 0.75)]);
            chevron(after);
        }
        Icon::Detach | Icon::Attach => {
            // A window, and an arrow that leaves it or comes back.
            line(&[
                (0.1, -0.3),
                (-1.0, -0.3),
                (-1.0, 1.0),
                (0.3, 1.0),
                (0.3, -0.1),
            ]);
            line(&[(-0.3, 0.3), (1.0, -1.0)]);
            match icon {
                Icon::Detach => full(&[(1.05, -1.05), (0.3, -0.95), (0.95, -0.3)]),
                _ => full(&[(-0.4, 0.4), (0.35, 0.3), (-0.3, -0.35)]),
            }
        }
    }
    response.on_hover_text(what)
}

/// The window of a detached pane.
fn pane_window(tab: Tab) -> egui::ViewportId {
    egui::ViewportId::from_hash_of(("pane", tab as u8))
}

/// What the FSM tab shows of an enumeration signal: how often it went from a value to
/// another, and the values it took.
type Steps = (HashMap<(u8, u8), usize>, HashSet<u8>);
/// For which signal and time that was counted.
type Visits = ((usize, u64), Arc<Steps>);
/// Where a thread that read a whole signal leaves what it found.
type Channel<T> = (mpsc::Sender<T>, mpsc::Receiver<T>);
/// The run that a comparison was made for: its time, and the run it was compared with.
type Compared = (u64, usize);

/// What the List tab shows: for what it was made, then a line for each time one of the
/// signals changes, with the values of all of them.
type Listing = ((u64, usize, Vec<String>, u64), Vec<(u64, Vec<String>)>);

struct App {
    shared: Arc<Mutex<Shared>>,
    /// The design units of the libraries, once the Library tab asked for them.
    units: Option<Vec<[String; 3]>>,
    /// Where the run is stopped: the calls, and the variables with their values.
    stack: Vec<String>,
    locals: Vec<[String; 4]>,
    /// The variable being changed in the Locals tab: its name and the text typed.
    var_edit: Option<(String, String)>,
    /// The memories of the design, the one shown, from which index and in which radix.
    memories: Vec<String>,
    chosen: Option<String>,
    mem_from: String,
    mem_file: String,
    mem_radix: &'static str,
    /// The elements read, each with its index.
    cells: Vec<[String; 2]>,
    /// They must be read again; the reading is going on.
    mem_stale: bool,
    mem_wait: bool,
    /// The panes that are in a window of their own.
    detached: Vec<Tab>,
    /// Where their windows are now, and where each opens (from the last time).
    places: Vec<(Tab, Place)>,
    opens: Vec<(Tab, Place)>,
    /// The element being changed in the Memory tab: its index and the text typed.
    mem_edit: Option<(String, String)>,
    /// A compilation changed the libraries since the list was read.
    stale: bool,
    commands: mpsc::Sender<String>,
    /// The transcript.
    lines: Vec<String>,
    input: String,
    history: Vec<String>,
    /// Which line of the history the arrows are at.
    recall: usize,
    tab: Tab,
    script: String,
    script_file: String,
    /// The scripts run from the window, the last first: kept as `script <file>` lines.
    recent: Vec<String>,
    /// The waveforms of the design, which the kernel fills.
    store: Option<Arc<Store>>,
    /// What was read of the store for this frame and the ones before, as long as `epoch`
    /// holds: the trace of a signal for a view, and the values at the cursor.
    traces_read: HashMap<usize, (View, Rc<Vec<Seg>>)>,
    values: HashMap<usize, Option<Vec<u8>>>,
    values_at: u64,
    /// When the store was last looked at during a run.
    looked: std::time::Instant,
    /// The source files of the design; the one that is shown, with its lines.
    sources: Vec<String>,
    source: Option<(String, Vec<String>)>,
    /// The breakpoints and where the run stopped, each as `file(line)`.
    breaks: Vec<String>,
    stopped: Option<String>,
    /// The line to bring into view.
    jump: Option<usize>,
    /// The signals of the wave view, and those that `add wave` named before they were known.
    rows: Vec<usize>,
    /// The titles of the dividers among the rows.
    dividers: Vec<String>,
    /// The dividers whose signals, down to the next divider, are folded away.
    folded: HashSet<usize>,
    /// The List tab: the time it starts from, how many lines it has, and what it shows.
    list_from: u64,
    list_lines: usize,
    listing: Option<Listing>,
    visits: Option<Visits>,
    /// What is being counted for the FSM tab on a thread, and where it comes back.
    visiting: Option<(usize, u64)>,
    visited: Channel<Visits>,
    /// `dataset open <file>`: the waveforms of another run to compare with, and for each
    /// signal that was looked at where it differs there (none when it is not in that run).
    reference: Option<Arc<Store>>,
    differ: HashMap<usize, Option<Differ>>,
    /// The signals that are being compared on threads, and where the answers come back.
    comparing: HashSet<usize>,
    compared: Channel<(usize, Compared, Differ)>,
    /// The value that is looked for in the selected signal.
    find: String,
    /// The vectors whose bits have rows of their own under them.
    expanded: HashSet<usize>,
    /// The row that is being dragged to another place.
    drag: Option<usize>,
    /// Each as after `add wave`: the signal, after `-radix <radix>` if it has one.
    wanted: Vec<String>,
    /// The radix of the signals that were given one.
    radix: HashMap<usize, String>,
    /// The radix of the others, when `radix` gave one.
    all: Option<String>,
    /// The top of the design, the file that keeps its wave setup between sessions, and the
    /// signals that the file holds.
    top: String,
    setup: PathBuf,
    saved: Vec<String>,
    /// The scopes of the design; those of the tree that are open, and the one whose
    /// signals Objects lists.
    scopes: Vec<Scope>,
    open: std::collections::HashSet<usize>,
    scope: usize,
    /// What Objects lists, and the filter and the scope it was made for.
    listed: Vec<usize>,
    listed_for: Option<(String, usize)>,
    /// The signals selected in Objects, and the one a Shift click counts from.
    picked: HashSet<usize>,
    pick_from: Option<usize>,
    filter: String,
    run_for: String,
    /// The time at the left of the wave view, in fs, and how many fs a point is.
    start: f64,
    scale: f64,
    cursor: u64,
    /// A second cursor, to measure from.
    marker: Option<u64>,
    /// Where a drag on the ruler started and where it is: the times to zoom to.
    range: Option<(f32, f32)>,
    /// The signal of the wave view that the keys work on.
    selected: Option<usize>,
    /// All the selected signals: with Ctrl or Shift and a click, there are several.
    selection: HashSet<usize>,
    /// The signals drawn as a curve.
    analog: HashSet<usize>,
    /// The Architecture tab: the diagrams of a scope, the scope they were asked for, and
    /// whether the data flow shows instead of the blocks.
    blocks: Option<(String, [Option<Arc<Diagram>>; 2])>,
    /// Their file, and the line of each process and assignment by its title.
    block_lines: Option<(String, Vec<(String, u32)>)>,
    blocks_asked: Option<String>,
    /// The diagram last drawn (its scope, data flow or not): a new one starts at its
    /// first instance or process rather than at a corner that may be empty.
    blocks_shown: Option<(String, bool)>,
    /// The scale the diagrams are drawn at: Ctrl and the wheel, or the buttons.
    enlarged: f32,
    /// Asked by the Fit button: the scale at which the whole diagram is in view.
    fit: bool,
    /// How the diagram was last seen: its scale, where it was scrolled to and the size of
    /// the view, so that a change of scale keeps the middle of the view in place.
    viewed: (f32, egui::Vec2, egui::Vec2),
    flow: bool,
    /// Names in the wave view without their path.
    // shortcut: not kept for the next start; save it beside the theme when asked for.
    short: bool,
    /// Rows of traces grow to fill the height of the view when there are few of them.
    fill: bool,
    /// The height of a row of traces in this frame.
    tall: f32,
    layout: Layout,
    /// The colour of the signals that were given one, as `tint` reads it.
    tints: HashMap<usize, String>,
    now: u64,
    busy: bool,
    /// The width of the traces, once they were shown.
    traces: Option<f32>,
    /// The first run was shown whole.
    fitted: bool,
    /// The colours of the theme shown, and the choice of theme as it was last saved.
    colors: Palette,
    /// The preferences as last written to their file.
    kept: String,
}

/// A widget at the left of a cell of the wave view.
fn cell(ui: &mut egui::Ui, size: (f32, f32), widget: impl egui::Widget) -> egui::Response {
    // A negative width is a cell that is filled from its right side.
    let layout = match size.0 < 0.0 {
        true => egui::Layout::right_to_left(egui::Align::Center),
        false => egui::Layout::left_to_right(egui::Align::Center),
    };
    let size = egui::vec2(size.0.abs(), size.1);
    ui.allocate_ui_with_layout(size, layout, |ui| {
        ui.set_min_size(size);
        ui.add(widget)
    })
    .inner
}

/// How the wave view is laid out, as `configure wave` sets it.
struct Layout {
    /// The widths of the names and of the values (`-namecolwidth`, `-valuecolwidth`).
    names: f32,
    values: f32,
    /// The height of a row: its text and `-rowmargin`.
    row: f32,
    /// Values against the right side of their column (`-justifyvalue right`).
    right: bool,
    /// The unit of the times of the ruler (`-timelineunits`), an index of `UNITS`.
    unit: Option<usize>,
    /// A cursor set within that many points of a change of the signal goes to that change
    /// (`-snapdistance`).
    // shortcut: 0 until a script sets it (ModelSim starts at 10); make it the default if
    // snapping is wanted without a wave.do.
    snap: f32,
}

impl Layout {
    /// One option of `configure wave` and its value; false for one that is not known.
    fn set(&mut self, option: &str, value: &str) -> bool {
        let number = value.parse::<f32>().ok().filter(|n| *n >= 0.0);
        match (option, number) {
            ("-namecolwidth", Some(n)) => self.names = n.clamp(40.0, 2000.0),
            ("-valuecolwidth", Some(n)) => self.values = n.clamp(30.0, 2000.0),
            // ModelSim's own margin is 4, which is the row as it was.
            ("-rowmargin", Some(n)) => self.row = 16.0 + n.min(40.0),
            ("-snapdistance", Some(n)) => self.snap = n,
            ("-justifyvalue", _) => self.right = value == "right",
            ("-timelineunits", _) => {
                let unit = if value == "sec" { "s" } else { value };
                self.unit = UNITS.iter().position(|u| *u == unit);
            }
            _ => return false,
        }
        true
    }

    /// The `configure wave` line that sets this layout again, as `write format wave` keeps it.
    fn text(&self, short: bool) -> String {
        let (names, values, margin) = (self.names, self.values, self.row - 16.0);
        let side = if self.right { "right" } else { "left" };
        let unit = self.unit.map_or(String::new(), |u| {
            format!(
                " -timelineunits {}",
                if UNITS[u] == "s" { "sec" } else { UNITS[u] }
            )
        });
        format!(
            "configure wave -namecolwidth {names} -valuecolwidth {values} -justifyvalue {side} \
             -signalnamewidth {} -snapdistance {} -rowmargin {margin}{unit}\n",
            u8::from(short),
            self.snap
        )
    }
}

/// The colours a signal can be given: the name, as `add wave -color` has it, on the dark
/// theme and on the light one.
const TINTS: [(&str, u32, u32); 9] = [
    ("yellow", 0xf2cc60, 0x9a6700),
    ("orange", 0xff9e64, 0xbc4c00),
    ("red", 0xff7b72, 0xcf222e),
    ("pink", 0xf778ba, 0xbf3989),
    ("violet", 0xbc8cff, 0x8250df),
    ("blue", 0x79c0ff, 0x0969da),
    ("cyan", 0x56d4dd, 0x1b7c83),
    ("green", 0x7ee787, 0x1a7f37),
    ("white", 0xe6edf3, 0x24292f),
];

/// The colour of a name of `TINTS` (or one ModelSim scripts use for it), or of `#rrggbb`.
fn tint(name: &str, dark: bool) -> Option<egui::Color32> {
    let rgb = |c: u32| egui::Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8);
    if let Some(hex) = name.strip_prefix('#').filter(|h| h.len() == 6) {
        return u32::from_str_radix(hex, 16).ok().map(rgb);
    }
    let name = match &*name.to_ascii_lowercase() {
        "gold" => "yellow".into(),
        "magenta" => "pink".into(),
        "purple" => "violet".into(),
        name => name.to_string(),
    };
    // Also the many shades scripts name (`OrangeRed`, `LightBlue`): the nearest of ours.
    let found = TINTS.iter().find(|t| name.contains(t.0))?;
    Some(rgb(if dark { found.1 } else { found.2 }))
}

/// The colours of the window: one set for the dark theme and one for the light, used by
/// the widgets and by what the window draws itself.
#[derive(Clone, Copy)]
struct Palette {
    /// Behind everything, raised things (buttons), those under the pointer, text fields.
    bg: egui::Color32,
    raised: egui::Color32,
    hover: egui::Color32,
    field: egui::Color32,
    stripe: egui::Color32,
    /// The lines behind the waves at the ticks of the time scale.
    grid: egui::Color32,
    border: egui::Color32,
    text: egui::Color32,
    weak: egui::Color32,
    accent: egui::Color32,
    select: egui::Color32,
    /// Waves: a known value, an unknown one (also errors), high impedance.
    known: egui::Color32,
    unknown: egui::Color32,
    floating: egui::Color32,
    cursor: egui::Color32,
    marker: egui::Color32,
    warning: egui::Color32,
    /// Saturation and value of the band behind an enumeration literal, whatever its hue.
    literal: (f32, f32),
}

fn palette(dark: bool) -> Palette {
    let rgb = |hex: u32| egui::Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8);
    match dark {
        true => Palette {
            bg: rgb(0x1a1d23),
            raised: rgb(0x2a2f3a),
            hover: rgb(0x363d4c),
            field: rgb(0x111318),
            stripe: rgb(0x20242c),
            grid: rgb(0x2a2f38),
            border: rgb(0x363c48),
            text: rgb(0xd8dde6),
            weak: rgb(0x8a93a3),
            accent: rgb(0x4f9cf5),
            select: rgb(0x264a73),
            known: rgb(0x56d37c),
            unknown: rgb(0xf06c6c),
            floating: rgb(0x6ea6ff),
            cursor: rgb(0xf5c84b),
            marker: rgb(0x5cc8ff),
            warning: rgb(0xe5b454),
            // In linear light, as `Hsva` counts: darker than the numbers look.
            literal: (0.70, 0.13),
        },
        false => Palette {
            bg: rgb(0xf7f8fa),
            raised: rgb(0xe4e7ed),
            hover: rgb(0xd5dae3),
            field: rgb(0xffffff),
            stripe: rgb(0xeef0f4),
            grid: rgb(0xe3e6eb),
            border: rgb(0xc9ced8),
            text: rgb(0x1d2230),
            weak: rgb(0x687083),
            accent: rgb(0x1c6dd0),
            select: rgb(0xcfe2fb),
            known: rgb(0x1b8a43),
            unknown: rgb(0xcf3434),
            floating: rgb(0x2764d8),
            cursor: rgb(0xb87400),
            marker: rgb(0x0b79c7),
            warning: rgb(0x9a6700),
            literal: (0.30, 0.80),
        },
    }
}

/// The look of the widgets in a theme, from its palette.
fn visuals(dark: bool) -> egui::Visuals {
    let p = palette(dark);
    let mut v = match dark {
        true => egui::Visuals::dark(),
        false => egui::Visuals::light(),
    };
    let line = |color| egui::Stroke::new(1.0, color);
    (v.panel_fill, v.window_fill) = (p.bg, p.bg);
    (v.extreme_bg_color, v.faint_bg_color) = (p.field, p.stripe);
    v.code.bg_color = p.stripe;
    (v.window_stroke, v.hyperlink_color) = (line(p.border), p.accent);
    (v.warn_fg_color, v.error_fg_color) = (p.warning, p.unknown);
    v.weak_text_color = Some(p.weak);
    v.selection = egui::style::Selection {
        bg_fill: p.select,
        stroke: line(p.text),
    };
    let radius = egui::CornerRadius::same(4);
    (v.window_corner_radius, v.menu_corner_radius) = (radius, radius);
    let widget = |fill, border, text| egui::style::WidgetVisuals {
        bg_fill: fill,
        weak_bg_fill: fill,
        bg_stroke: line(border),
        corner_radius: radius,
        fg_stroke: line(text),
        expansion: 0.0,
    };
    v.widgets = egui::style::Widgets {
        noninteractive: widget(p.bg, p.border, p.text),
        inactive: widget(p.raised, p.raised, p.text),
        hovered: widget(p.hover, p.accent, p.text),
        active: widget(p.select, p.accent, p.text),
        open: widget(p.raised, p.border, p.text),
    };
    v
}

/// What the file of preferences holds: the theme on its first line (all of it, once), then
/// `short` when names are shown without their path and `scale <n>` for the diagrams.
fn preferences(text: &str) -> (&str, bool, f32) {
    let mut lines = text.lines().map(str::trim);
    let theme = lines.next().unwrap_or_default();
    let (mut short, mut scale) = (false, 1.0);
    for line in lines {
        match line.split_once(' ') {
            Some(("scale", n)) => scale = n.parse().unwrap_or(1.0),
            _ => short |= line == "short",
        }
    }
    (theme, short, scale)
}

/// The place of a window: left, top, width and height.
type Place = [f32; 4];

/// The panes that the file of preferences leaves in a window of their own, with the place
/// of that window when it is known: `out <pane> [<left> <top> <width> <height>]`.
fn detached(text: &str) -> Vec<(Tab, Option<Place>)> {
    let tabs = TABS.iter().map(|(tab, _)| *tab);
    let all: Vec<Tab> = tabs
        .chain([Tab::Design, Tab::Objects, Tab::Waves])
        .collect();
    let out = |line: &str| {
        let mut words = line.split_whitespace();
        (words.next() == Some("out")).then_some(())?;
        let name = words.next()?;
        let tab = *all.iter().find(|tab| format!("{tab:?}") == name)?;
        let numbers: Vec<f32> = words.filter_map(|w| w.parse().ok()).collect();
        Some((tab, numbers.try_into().ok()))
    };
    text.lines().filter_map(out).collect()
}

/// Where the preferences are kept, for every project of the user.
fn theme_file() -> Option<std::path::PathBuf> {
    let home = || std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config"));
    let dir = std::env::var_os("XDG_CONFIG_HOME").or(std::env::var_os("APPDATA"));
    Some(dir.map(Into::into).or_else(home)?.join("vdbg/theme"))
}
/// How many elements of a memory the Memory tab shows.
const MEMORY: i64 = 256;

/// Where a value of a curve is drawn between the lowest and the highest of the view.
fn level(value: f64, (low, high): (f64, f64), (top, bottom): (f32, f32)) -> f32 {
    let share = if high > low {
        (value - low) / (high - low)
    } else {
        0.5
    };
    bottom - (bottom - top) * share as f32
}
/// A row of the wave view from this number on is a divider: its place in `App::dividers`.
const DIVIDER: usize = 1 << 40;

/// Room around the blocks of a diagram for the labels at the ends of the stubs.
const MARGIN: f32 = 150.0;

impl App {
    fn send(&mut self, command: &str) {
        if command.trim().is_empty() {
            return;
        }
        self.lines
            .extend(command.lines().map(|l| format!("VSIM> {l}")));
        // Where the run stopped holds until the next command.
        (self.busy, self.stopped) = (true, None);
        (self.stack, self.locals) = (vec![], vec![]);
        let _ = self.commands.send(format!("{command}\n"));
    }

    /// What the session said since the last frame.
    fn take_notes(&mut self, ctx: &egui::Context) {
        let (notes, code) = {
            let mut shared = self.shared.lock().unwrap();
            (std::mem::take(&mut shared.notes), shared.code)
        };
        for note in notes {
            match note {
                Note::Line(line) => self.lines.push(line),
                Note::Wave(name) => self.wanted.push(name),
                Note::Units(units) => self.units = Some(units),
                Note::Blocks(scope, diagrams, lines) => {
                    (self.blocks, self.block_lines) = (Some((scope, diagrams)), lines);
                }
                Note::Stopped(stack, locals) => (self.stack, self.locals) = (stack, locals),
                Note::Memories(names) => {
                    self.chosen = names.first().cloned();
                    (self.memories, self.cells, self.mem_stale) = (names, vec![], true);
                }
                Note::Memory(name, cells) => {
                    if self.chosen.as_ref() == Some(&name) {
                        self.cells = cells;
                    }
                }
                Note::Break(at) => {
                    if let Some((file, line)) = at.rsplit_once('(') {
                        self.open(file);
                        self.jump = line.trim_end_matches(')').parse().ok();
                        self.tab = Tab::Source;
                    }
                    self.stopped = Some(at);
                }
                Note::Breaks(breaks) => self.breaks = breaks,
                Note::Loaded(store, sources) => {
                    (self.sources, self.source, self.breaks) = (sources, None, vec![]);
                    let shown = self.row_paths();
                    (self.rows, self.radix, self.selected) = (vec![], HashMap::new(), None);
                    self.analog.clear();
                    self.tints.clear();
                    self.dividers.clear();
                    self.folded.clear();
                    self.selection.clear();
                    self.expanded.clear();
                    (self.scopes, self.listed_for) = (scopes(&store), None);
                    let top = store.sigs.first();
                    let top = top.map_or("", |s| s.name.split('/').nth(1).unwrap_or(""));
                    // The same design again keeps its signals and the view; another one
                    // gets the signals it had in the last session.
                    if top != self.top {
                        (self.open, self.scope) = ([0].into(), 0);
                        self.top = top.to_string();
                        self.setup = std::env::current_dir().unwrap_or_default();
                        self.setup.push(format!(".vdbg/{top}.wave.do"));
                        let text = std::fs::read_to_string(&self.setup).unwrap_or_default();
                        self.saved = setup_paths(&text);
                        self.wanted.splice(0..0, self.saved.clone());
                        (self.start, self.scale, self.fitted, self.cursor) = (0.0, 1e6, false, 0);
                        self.marker = None;
                    } else {
                        self.wanted.splice(0..0, shown);
                    }
                    self.store = Some(store);
                    self.forget();
                }
                Note::Ended => {
                    self.busy = false;
                    // What was recorded until then stays to look at.
                    if let Some(store) = &self.store {
                        store.sync();
                        self.now = store.now();
                    }
                    self.forget();
                }
                Note::Busy => self.busy = true,
                Note::Idle(now) => {
                    (self.busy, self.now) = (false, now);
                    // The memory may have changed, unless this ends the reading of it.
                    if !std::mem::take(&mut self.mem_wait) {
                        self.mem_stale = true;
                    }
                    // Opened without a design: the first thing to do is to pick one.
                    if self.store.is_none() && self.units.is_none() && self.lines.is_empty() {
                        self.tab = Tab::Library;
                    }
                    // The run has stopped: all of it is there to read.
                    if let Some(store) = &self.store {
                        store.sync();
                    }
                    self.forget();
                    if let Some(e) = self.store.as_ref().and_then(|s| s.failed()) {
                        self.lines
                            .push(format!("# ** Warning: the waveforms stop here: {e}"));
                    }
                    // The first run is shown whole.
                    if !self.fitted && self.end() > 0 {
                        self.fitted = true;
                        self.fit(ctx);
                    }
                }
            }
        }
        for entry in std::mem::take(&mut self.wanted) {
            if let Some(command) = entry.strip_prefix('!') {
                // Signals that are still looked for come first, as in the script.
                match self.store.is_none() && self.busy {
                    true => self.wanted.push(entry),
                    false => self.window_command(ctx, command),
                }
                continue;
            }
            if let Some(title) = entry.strip_prefix("-divider ") {
                let title = title.trim_matches(['{', '}']).to_string();
                // A group is named once, however many `add wave -group` fill it.
                if !self.dividers.contains(&title) {
                    self.rows.push(DIVIDER + self.dividers.len());
                    self.dividers.push(title);
                }
                continue;
            }
            // `-in {group}`: after the last signal of that group, not at the end.
            let placed = entry.strip_prefix("-in {").and_then(|e| e.split_once("} "));
            let (group, signal) = placed.map_or((None, &*entry), |(g, s)| (Some(g), s));
            let curve = signal.strip_prefix("-analog ");
            let signal = curve.unwrap_or(signal);
            let color = signal
                .strip_prefix("-color ")
                .and_then(|e| e.split_once(' '));
            let (color, signal) = color.unwrap_or(("", signal));
            let radix = signal
                .strip_prefix("-radix ")
                .and_then(|e| e.split_once(' '));
            let (radix, name) = radix.unwrap_or(("", signal));
            let found = self.store.as_ref().map(|s| find(s, name));
            match found.unwrap_or_default() {
                found if found.is_empty() && self.store.is_none() && self.busy => {
                    self.wanted.push(entry)
                }
                found if found.is_empty() => {
                    self.lines
                        .push(format!("# ** Error: add wave: no signal `{name}`"));
                }
                found => {
                    for v in found {
                        if !self.rows.contains(&v) {
                            let title = group.and_then(|g| {
                                let row =
                                    |r: &usize| *r >= DIVIDER && self.dividers[r - DIVIDER] == g;
                                self.rows.iter().position(row)
                            });
                            let end = title.map_or(self.rows.len(), |title| {
                                let rest = self.rows[title + 1..].iter();
                                title + 1 + rest.take_while(|r| **r < DIVIDER).count()
                            });
                            self.rows.insert(end, v);
                        }
                        if !radix.is_empty() {
                            self.radix.insert(v, radix.to_string());
                        }
                        if curve.is_some() {
                            self.analog.insert(v);
                        }
                        if !color.is_empty() {
                            self.tints.insert(v, color.to_string());
                        }
                    }
                }
            }
        }
        // A run that is going on shows, four times a second.
        if self.busy && self.looked.elapsed().as_millis() >= 250 {
            self.forget();
        }
        if self.busy {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
        // The oldest lines go, a batch at a time: a run that prints without end does not
        // fill the memory.
        if self.lines.len() > MOST_LINES + MOST_LINES / 10 {
            self.lines.drain(..self.lines.len() - MOST_LINES);
        }
        // What the threads that read whole signals have found.
        while let Ok((sig, made, found)) = self.compared.1.try_recv() {
            self.comparing.remove(&sig);
            if Some(made) == self.compared_with() {
                self.differ.insert(sig, Some(found));
            }
        }
        if let Ok(visits) = self.visited.1.try_recv() {
            (self.visits, self.visiting) = (Some(visits), None);
        }
        if !self.comparing.is_empty() || self.visiting.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
        if code.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// What a script asks of the wave view: `zoom`, `cursor`, `delete`, `radix`, `write`.
    fn window_command(&mut self, ctx: &egui::Context, command: &str) {
        let words: Vec<&str> = command.split(' ').collect();
        let width = self
            .traces
            .unwrap_or(ctx.content_rect().width() - 620.0)
            .max(100.0) as f64;
        // The view that was asked for is not replaced by the whole of the first run.
        self.fitted = true;
        match words.as_slice() {
            ["zoom", "full"] => self.fit(ctx),
            ["zoom", "in", factor] => self.zoom(1.0 / factor.parse().unwrap_or(2.0)),
            ["zoom", "out", factor] => self.zoom(factor.parse().unwrap_or(2.0)),
            ["zoom", "range", from, to] => {
                let (from, to): (f64, f64) =
                    (from.parse().unwrap_or(0.0), to.parse().unwrap_or(1.0));
                (self.start, self.scale) = (from, ((to - from) / width).max(1e-3));
            }
            ["cursor", time] => self.cursor = time.parse().unwrap_or(0),
            // The number of path elements shown: all of them at 0, the name alone otherwise.
            ["configure", "-signalnamewidth", n] => self.short = *n != "0",
            ["configure", option, value] => {
                let columns = self.layout.names + self.layout.values;
                let known = self.layout.set(option, value);
                // The traces have what the columns leave: a fit that follows counts on it.
                let columns = self.layout.names + self.layout.values - columns;
                self.traces = self.traces.map(|traces| traces - columns);
                if !known {
                    self.lines
                        .push(format!("# ** Warning: configure wave {option}: not known"));
                }
            }
            ["delete", name] => {
                let found = self.store.as_ref().map(|s| find(s, name));
                let found = found.unwrap_or_default();
                self.rows.retain(|row| !found.contains(row));
                found.iter().for_each(|sig| _ = self.radix.remove(sig));
            }
            ["radix", radix] => self.all = Some(radix.to_string()).filter(|r| !r.is_empty()),
            ["library"] => self.stale = true,
            ["compare"] => (self.reference, self.differ) = (None, HashMap::new()),
            ["compare", file @ ..] => {
                let file = file.join(" ");
                match Store::open(std::path::Path::new(&file)) {
                    Ok(reference) => {
                        (self.reference, self.differ) = (Some(reference), HashMap::new());
                        self.lines.push(format!(
                            "# Comparing with {file}: differences show in red in the waves."
                        ));
                    }
                    Err(e) => self
                        .lines
                        .push(format!("# ** Error: dataset open: {file}: {e}")),
                }
            }
            ["list", file @ ..] => {
                let file = file.join(" ");
                if let Err(e) = self.write_list(&file) {
                    self.lines
                        .push(format!("# ** Error: write list: {file}: {e}"));
                }
            }
            ["write", file @ ..] => {
                let file = file.join(" ");
                // Also as ModelSim writes it: the layout, the times shown and the cursor.
                let width = self.traces.unwrap_or(600.0) as f64 * self.scale;
                let (start, end) = (self.start.max(0.0) as u64, (self.start + width) as u64);
                let text = format!(
                    "{}{}WaveRestoreCursors {{{{Cursor 1}} {{{} fs}} 0}}\n\
                     WaveRestoreZoom {{{} fs}} {{{end} fs}}\n",
                    setup_text(&self.row_paths()),
                    self.layout.text(self.short),
                    self.cursor,
                    start,
                );
                if let Err(e) = std::fs::write(&file, text) {
                    self.lines
                        .push(format!("# ** Error: write format wave: {file}: {e}"));
                }
            }
            _ => {}
        }
    }

    fn row_paths(&self) -> Vec<String> {
        let sigs = self.store.iter().flat_map(|s| &s.sigs);
        let sigs: Vec<&crate::wave::Sig> = sigs.collect();
        let curve = |v: &usize| {
            let curve = if self.analog.contains(v) {
                "-analog "
            } else {
                ""
            };
            match self.tints.get(v) {
                Some(color) => format!("{curve}-color {color} "),
                None => curve.to_string(),
            }
        };
        let entry = |v: &usize| match self.radix.get(v) {
            _ if *v >= DIVIDER => format!("-divider {{{}}}", self.dividers[v - DIVIDER]),
            Some(radix) => format!("{}-radix {radix} {}", curve(v), sigs[*v].name),
            None => format!("{}{}", curve(v), sigs[*v].name),
        };
        self.rows.iter().map(entry).collect()
    }

    /// The store has more than what was read of it.
    fn forget(&mut self) {
        self.differ.clear();
        self.traces_read.clear();
        self.values.clear();
        self.looked = std::time::Instant::now();
        if let (true, Some(store)) = (self.busy, &self.store) {
            store.flush();
            self.now = store.now();
        }
    }

    /// The value of a signal at the cursor, as shown.
    fn value(&mut self, sig: usize, radix: Option<&str>) -> String {
        if self.values_at != self.cursor {
            self.values.clear();
            self.values_at = self.cursor;
        }
        let Some(store) = &self.store else {
            return String::new();
        };
        let value = self.values.entry(sig);
        let value = value.or_insert_with(|| store.at(sig, self.cursor));
        (value.as_ref()).map_or(String::new(), |v| shown(store, sig, v, radix))
    }

    /// Writes the wave setup when it changed, for the next session.
    fn save_setup(&mut self) {
        // Not while signals are still looked for, which is a setup half restored.
        let rows = self.row_paths();
        if self.busy || !self.wanted.is_empty() || rows == self.saved {
            return;
        }
        self.saved = rows;
        let written = (self.setup.parent().map(std::fs::create_dir_all))
            .unwrap_or(Ok(()))
            .and_then(|()| std::fs::write(&self.setup, setup_text(&self.saved)));
        if let Err(e) = written {
            let file = self.setup.display();
            self.lines
                .push(format!("# ** Warning: wave setup not saved: {file}: {e}"));
        }
    }

    /// Shows a source file.
    fn open(&mut self, file: &str) {
        if self.source.as_ref().is_none_or(|(shown, _)| shown != file) {
            let text = std::fs::read_to_string(file).unwrap_or_else(|e| format!("{file}: {e}"));
            self.source = Some((file.to_string(), text.lines().map(String::from).collect()));
        }
    }

    /// The source tab: a click left of a line sets or removes its breakpoint.
    fn source_view(&mut self, ui: &mut egui::Ui) {
        if self.source.is_none()
            && let Some(first) = self.sources.first().cloned()
        {
            self.open(&first);
        }
        let Some((file, lines)) = self.source.clone() else {
            ui.label("No design is loaded.");
            return;
        };
        let name = |path: &str| path.rsplit('/').next().unwrap_or(path).to_string();
        let mut chosen = None;
        ui.horizontal(|ui| {
            let files = egui::ComboBox::from_id_salt("sources").selected_text(name(&file));
            files.show_ui(ui, |ui| {
                for source in &self.sources {
                    if ui.selectable_label(*source == file, name(source)).clicked() {
                        chosen = Some(source.clone());
                    }
                }
            });
            ui.label(&file);
        });
        let row = ui.text_style_height(&egui::TextStyle::Monospace);
        let mut view = egui::ScrollArea::both().auto_shrink(false);
        if let Some(line) = self.jump.take() {
            let pitch = row + ui.spacing().item_spacing.y;
            view = view.vertical_scroll_offset((line as f32 - 6.0).max(0.0) * pitch);
        }
        let mut toggle = None;
        view.show_rows(ui, row, lines.len(), |ui, rows| {
            // Rows as high as their text, which is what the scrolling counts with.
            ui.spacing_mut().interact_size.y = row;
            for n in rows {
                let at = format!("{file}({})", n + 1);
                let (set, here) = (
                    self.breaks.contains(&at),
                    self.stopped.as_ref() == Some(&at),
                );
                ui.horizontal(|ui| {
                    let mark = match (here, set) {
                        (true, _) => "▶",
                        (_, true) => "●",
                        _ => "  ",
                    };
                    let mark = egui::RichText::new(mark)
                        .monospace()
                        .color(self.colors.unknown);
                    let number = egui::RichText::new(format!("{:4}", n + 1))
                        .monospace()
                        .weak();
                    let click = egui::Sense::click();
                    let mark = ui.add(egui::Label::new(mark).selectable(false).sense(click));
                    let number = ui.add(egui::Label::new(number).selectable(false).sense(click));
                    if mark.clicked() || number.on_hover_text("Breakpoint").clicked() {
                        toggle = Some((n + 1, set));
                    }
                    let text = egui::RichText::new(&lines[n]).monospace();
                    ui.label(if here {
                        text.background_color(self.colors.select)
                    } else {
                        text
                    });
                });
            }
        });
        if let Some((line, set)) = toggle {
            self.send(&format!(
                "{} {{{file}}} {line}",
                if set { "bd" } else { "bp" }
            ));
        }
        if let Some(file) = chosen {
            self.open(&file);
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            if icon(ui, Icon::Run, "Run for the time beside (run <time>)").clicked() {
                self.send(&format!("run {}", self.run_for));
            }
            ui.add(egui::TextEdit::singleline(&mut self.run_for).desired_width(70.0));
            if icon(ui, Icon::RunAll, "Run to the end (run -all)").clicked() {
                self.send("run -all");
            }
            if icon(ui, Icon::Continue, "Continue (run -continue)").clicked() {
                self.send("run -continue");
            }
            if icon(ui, Icon::Step, "Step into (step)").clicked() {
                self.send("step");
            }
            if icon(ui, Icon::StepOver, "Step over (step -over)").clicked() {
                self.send("step -over");
            }
            let restart = "Restart from time 0, with the same waves and breakpoints (restart -f)";
            if icon(ui, Icon::Restart, restart).clicked() {
                self.send("restart -f");
            }
            if icon(ui, Icon::Break, "Break: stops the run").clicked() {
                rt::STOP.store(true, Ordering::Relaxed);
            }
            let script = icon(
                ui,
                Icon::Script,
                "Run a script: choose a Tcl or .do file (do <file>); right click: the last ones",
            );
            if script.clicked()
                && let Some(file) = script_file()
            {
                self.do_script(file);
            }
            script.context_menu(|ui| self.recent_scripts(ui));
            ui.separator();
            if icon(ui, Icon::ZoomIn, "Zoom in (+)").clicked() {
                self.zoom(0.5);
            }
            if icon(ui, Icon::ZoomOut, "Zoom out (-)").clicked() {
                self.zoom(2.0);
            }
            if icon(ui, Icon::Fit, "Fit: the whole run (F)").clicked() {
                self.fit(ui.ctx());
            }
            if self.reference.is_some() {
                let diff = "difference with the other run";
                if icon(
                    ui,
                    Icon::Diff(false),
                    &format!("The {diff} before the cursor"),
                )
                .clicked()
                {
                    self.difference(false);
                }
                if icon(ui, Icon::Diff(true), &format!("The next {diff}")).clicked() {
                    self.difference(true);
                }
            }
            let edge = "of the selected signal (left and right arrows)";
            let before = format!("The change before the cursor {edge}");
            if icon(ui, Icon::Edge(false), &before).clicked() {
                self.edge(false);
            }
            if icon(ui, Icon::Edge(true), &format!("The next change {edge}")).clicked() {
                self.edge(true);
            }
            // The radix of the selected signal, of all those without one when none is.
            let chosen = self.selected.and_then(|v| self.radix.get(&v));
            let chosen = chosen.or(self.all.as_ref()).cloned();
            let mut picked = None;
            egui::ComboBox::from_id_salt("radix")
                .selected_text(format!("Radix: {}", chosen.as_deref().unwrap_or("default")))
                .show_ui(ui, |ui| {
                    let radixes = ["hex", "binary", "octal", "decimal", "unsigned", "symbolic"];
                    for radix in radixes {
                        let is = chosen.as_deref() == Some(radix);
                        if ui.selectable_label(is, radix).clicked() {
                            picked = Some(radix.to_string());
                        }
                    }
                });
            match picked {
                Some(radix) if self.selection.is_empty() => self.all = Some(radix),
                Some(radix) => self.set_radix(None, Some(&radix)),
                None => {}
            }
            let find = egui::TextEdit::singleline(&mut self.find)
                .hint_text("Find value")
                .desired_width(90.0);
            let find = ui.add(find).on_hover_text(
                "Enter moves the cursor to the next time the selected signal shows this value",
            );
            if find.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                let wanted = self.find.clone();
                self.find_value(&wanted);
            }
            ui.separator();
            // The theme: as the system has it, or one of the two.
            let mut theme = ui.ctx().options(|o| o.theme_preference);
            egui::ComboBox::from_id_salt("theme")
                .width(60.0)
                .selected_text(format!("{theme:?}"))
                .show_ui(ui, |ui| {
                    use egui::ThemePreference::{Dark, Light, System};
                    for choice in [System, Dark, Light] {
                        ui.selectable_value(&mut theme, choice, format!("{choice:?}"));
                    }
                })
                .response
                .on_hover_text("Theme");
            ui.ctx().set_theme(theme);
            // Whole on the next line when the window is narrow, never cut in two.
            let whole = |text: String| egui::Label::new(text).extend();
            ui.add(whole(format!("Now: {}", time_text(self.now))));
            ui.add(whole(format!("Cursor: {}", time_text(self.cursor))))
                .on_hover_text("Shift and click in the waves sets a marker to measure from");
            if let Some(marker) = self.marker {
                let between = time_text(self.cursor.abs_diff(marker));
                ui.add(whole(format!(
                    "Marker: {}  Between: {between}",
                    time_text(marker)
                )));
                if ui
                    .small_button("x")
                    .on_hover_text("Removes the marker")
                    .clicked()
                {
                    self.marker = None;
                }
            }
            // Not a spinner: it would draw the whole window at each frame of a long run.
            if self.busy {
                ui.weak("running...");
            }
        });
    }

    /// Shows the whole simulation.
    fn fit(&mut self, ctx: &egui::Context) {
        let width = self
            .traces
            .unwrap_or(ctx.content_rect().width() - 620.0)
            .max(100.0);
        (self.start, self.scale) = (
            0.0,
            (self.end().max(1) as f64 / width as f64 * 1.05).max(1e-3),
        );
    }

    /// Zooms around the middle of the view.
    fn zoom(&mut self, factor: f64) {
        let half = self.traces.unwrap_or(600.0) as f64 / 2.0;
        let middle = self.start + half * self.scale;
        self.scale = (self.scale * factor).max(1e-3);
        self.start = (middle - half * self.scale).max(0.0);
    }

    /// Moves the cursor to the next or the last change of the selected signal, the first
    /// of the wave view when none is, and brings it into view.
    fn edge(&mut self, after: bool) {
        let first = self.rows.iter().find(|v| **v < DIVIDER);
        let sig = self.selected.or(first.copied());
        let (Some(store), Some(sig)) = (&self.store, sig) else {
            return;
        };
        let Some(time) = store.edge(sig, self.cursor, after) else {
            return;
        };
        self.cursor = time;
        let width = self.traces.unwrap_or(600.0) as f64 * self.scale;
        if (time as f64) < self.start || time as f64 > self.start + width {
            self.start = (time as f64 - width / 2.0).max(0.0);
        }
    }

    /// The keys of the wave view, when no text is being typed.
    fn keys(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let pressed = |key| ctx.input(|i| i.key_pressed(key));
        if pressed(egui::Key::ArrowRight) || pressed(egui::Key::ArrowLeft) {
            self.edge(pressed(egui::Key::ArrowRight));
        }
        if pressed(egui::Key::Plus) || pressed(egui::Key::Equals) {
            self.zoom(0.5);
        }
        if pressed(egui::Key::Minus) {
            self.zoom(2.0);
        }
        if pressed(egui::Key::F) {
            self.fit(ctx);
        }
        if pressed(egui::Key::Delete) {
            self.remove(None);
        }
        if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::A)) {
            self.selection = self.rows.iter().copied().filter(|v| *v < DIVIDER).collect();
        }
        // Ctrl+C: the selected signals, each with its value at the cursor.
        if ctx.input(|i| i.events.contains(&egui::Event::Copy)) && !self.selection.is_empty() {
            let mut lines = vec![];
            for v in self.rows.clone() {
                if self.selection.contains(&v) {
                    let radix = self.radix.get(&v).or(self.all.as_ref()).cloned();
                    let value = self.value(v, radix.as_deref());
                    let name = self.store.as_ref().map(|s| s.sigs[v].name.clone());
                    lines.push(format!("{} {value}", name.unwrap_or_default()));
                }
            }
            ctx.copy_text(lines.join("\n"));
        }
    }

    /// The signals that a command on one of them is for: all the selected ones when it is
    /// one of them, or when none is given.
    fn targets(&self, of: Option<usize>) -> Vec<usize> {
        match of {
            Some(v) if !self.selection.contains(&v) => vec![v],
            _ => self.selection.iter().copied().collect(),
        }
    }

    fn set_radix(&mut self, of: Option<usize>, radix: Option<&str>) {
        for v in self.targets(of) {
            match radix {
                Some(radix) => self.radix.insert(v, radix.to_string()),
                None => self.radix.remove(&v),
            };
        }
    }

    /// Removes rows from the wave view: a divider, or signals as `targets` has them.
    fn remove(&mut self, of: Option<usize>) {
        let gone = match of {
            Some(divider) if divider >= DIVIDER => vec![divider],
            of => self.targets(of),
        };
        self.rows.retain(|row| !gone.contains(row));
        for v in gone {
            self.radix.remove(&v);
            self.tints.remove(&v);
            self.selection.remove(&v);
        }
        self.selected = self.selected.filter(|v| self.selection.contains(v));
    }

    /// Selects the scope of a signal in the design tree, which opens down to it.
    fn show_in_design(&mut self, sig: usize) {
        if let Some(scope) = self.scopes.iter().position(|s| s.sigs.contains(&sig)) {
            self.select_scope(scope);
        }
    }

    fn select_scope(&mut self, scope: usize) {
        (self.scope, self.filter) = (scope, String::new());
        let mut depth = self.scopes[scope].depth;
        for outer in (0..scope).rev() {
            if self.scopes[outer].depth < depth {
                depth = self.scopes[outer].depth;
                self.open.insert(outer);
            }
        }
    }

    /// The end of what there is to show.
    fn end(&self) -> u64 {
        self.now
    }

    /// The tree of the design: a click on a scope lists its signals in Objects.
    fn design(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("Design");
            self.detach(Tab::Design, ui);
        });
        // The scopes that show: those inside a closed one do not.
        let (mut shown, mut closed) = (vec![], None);
        for (i, scope) in self.scopes.iter().enumerate() {
            if closed.is_some_and(|depth| scope.depth > depth) {
                continue;
            }
            shown.push(i);
            closed = (scope.parent && !self.open.contains(&i)).then_some(scope.depth);
        }
        let row = ui.spacing().interact_size.y;
        let (mut toggle, mut add) = (None, None);
        let tree = egui::ScrollArea::both()
            .id_salt("design")
            .auto_shrink(false);
        tree.show_rows(ui, row, shown.len(), |ui, rows| {
            for &i in &shown[rows] {
                let scope = &self.scopes[i];
                ui.horizontal(|ui| {
                    ui.add_space(scope.depth as f32 * 14.0);
                    let arrow = match (scope.parent, self.open.contains(&i)) {
                        (false, _) => " ",
                        (true, true) => "-",
                        (true, false) => "+",
                    };
                    let arrow = egui::Label::new(egui::RichText::new(arrow).monospace());
                    let arrow = ui.add(arrow.selectable(false).sense(egui::Sense::click()));
                    let name = scope.path.rsplit('/').next().unwrap_or_default();
                    let name = ui.selectable_label(self.scope == i, name);
                    if name.clicked() {
                        self.scope = i;
                    }
                    if arrow.clicked() || name.double_clicked() {
                        toggle = Some(i);
                    }
                    name.context_menu(|ui| {
                        if ui.button("Add its signals to the waves").clicked() {
                            add = Some(i);
                        }
                    });
                });
            }
        });
        if let Some(i) = toggle
            && !self.open.remove(&i)
        {
            self.open.insert(i);
        }
        if let Some(i) = add {
            let new: Vec<usize> = (self.scopes[i].sigs.iter().copied())
                .filter(|v| !self.rows.contains(v))
                .collect();
            self.rows.extend(new);
        }
    }

    /// The signals of the scope that is selected, or with a filter those of the whole
    /// design whose path has it, with their value at the cursor.
    fn objects(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("Objects");
            self.detach(Tab::Objects, ui);
        });
        let filter = egui::TextEdit::singleline(&mut self.filter);
        ui.add(filter.hint_text("Find in the whole design"));
        let Some(store) = self.store.clone() else {
            return;
        };
        let wanted = Some((self.filter.to_lowercase(), self.scope));
        if self.listed_for != wanted {
            let (filter, scope) = wanted.clone().unwrap();
            let named = |v: &usize| store.sigs[*v].name.to_lowercase().contains(&filter);
            self.listed = match (filter.is_empty(), self.scopes.get(scope)) {
                (true, Some(scope)) => scope.sigs.clone(),
                (true, None) => vec![],
                (false, _) => (0..store.sigs.len()).filter(named).collect(),
            };
            self.listed_for = wanted;
        }
        let (listed, whole) = (std::mem::take(&mut self.listed), !self.filter.is_empty());
        let row = ui.spacing().interact_size.y;
        let (mut add, mut trace) = (vec![], None);
        // Ctrl and Shift pick several, as in the wave view: a bank of signals goes in at once.
        let (ctrl, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
        self.picked.retain(|v| listed.contains(v));
        ui.horizontal(|ui| {
            let some = !self.picked.is_empty();
            let button = egui::Button::new(format!("Add {} to the waves", self.picked.len()));
            if ui.add_enabled(some, button).clicked() {
                add.extend(listed.iter().filter(|v| self.picked.contains(v)));
            }
            if ui
                .button("All")
                .on_hover_text("Selects all those listed")
                .clicked()
            {
                self.picked = listed.iter().copied().collect();
            }
        });
        // Names can be long: they scroll, the panel keeps its width.
        let list = egui::ScrollArea::both()
            .id_salt("objects")
            .auto_shrink(false);
        list.show_rows(ui, row, listed.len(), |ui, rows| {
            for &v in &listed[rows] {
                let path = &store.sigs[v].name;
                let name = match whole {
                    true => path,
                    false => path.rsplit('/').next().unwrap_or_default(),
                };
                let label = format!("{name}  {}", self.value(v, None));
                let label = ui.selectable_label(self.picked.contains(&v), label);
                let label = label.on_hover_text(
                    "Double click to add to the waves; Ctrl or Shift and a click selects several",
                );
                if label.clicked() {
                    let place = |v: usize| listed.iter().position(|l| *l == v);
                    match (ctrl, shift, self.pick_from.and_then(place), place(v)) {
                        (_, true, Some(from), Some(to)) => {
                            let range = from.min(to)..=from.max(to);
                            self.picked.extend(&listed[range]);
                        }
                        (true, ..) => {
                            if !self.picked.remove(&v) {
                                self.picked.insert(v);
                            }
                        }
                        _ => self.picked = HashSet::from([v]),
                    }
                    if !shift {
                        self.pick_from = Some(v);
                    }
                }
                if label.double_clicked() {
                    add.push(v);
                }
                label.context_menu(|ui| {
                    if ui.button("Add the selected to the waves").clicked() {
                        add.push(v);
                        add.extend(listed.iter().filter(|l| self.picked.contains(l)));
                    }
                    for command in ["drivers", "readers"] {
                        if ui.button(format!("Show its {command}")).clicked() {
                            trace = Some(format!("{command} {path}"));
                        }
                    }
                });
            }
        });
        self.listed = listed;
        if let Some(command) = trace {
            self.tab = Tab::Shell;
            self.send(&command);
        }
        // In the order of the list, each once.
        for v in add {
            if !self.rows.contains(&v) {
                self.rows.push(v);
            }
        }
    }

    /// Lines of the List: from a time on, each time one of the signals changes, with the
    /// values of all of them then.
    fn listed(
        &self,
        store: &Store,
        sigs: &[usize],
        from: u64,
        most: usize,
    ) -> Vec<(u64, Vec<String>)> {
        let radix = |v: &usize| self.radix.get(v).or(self.all.as_ref());
        let values = |time: u64| -> Vec<String> {
            let value = |v: &usize| {
                let value = store.at(*v, time);
                value.map_or(String::new(), |value| {
                    shown(store, *v, &value, radix(v).map(String::as_str))
                })
            };
            sigs.iter().map(value).collect()
        };
        let mut lines = vec![(from, values(from))];
        while lines.len() < most {
            let time = lines[lines.len() - 1].0;
            let next = sigs.iter().filter_map(|v| store.edge(*v, time, true)).min();
            let Some(next) = next else { break };
            lines.push((next, values(next)));
        }
        lines
    }

    /// `write list <file>`: the List from the start, as text.
    fn write_list(&self, file: &str) -> std::io::Result<()> {
        // shortcut: no more than this many lines, said in the file; write in parts as the
        // lines are made when someone lists a longer run.
        const MOST: usize = 100_000;
        let Some(store) = &self.store else {
            return Ok(());
        };
        let sigs: Vec<usize> = (self.rows.iter().copied().filter(|v| *v < DIVIDER)).collect();
        let names: Vec<&str> = sigs.iter().map(|v| &*store.sigs[*v].name).collect();
        let mut text = format!("time {}\n", names.join(" "));
        let lines = self.listed(store, &sigs, 0, MOST);
        for (time, values) in &lines {
            text += &format!("{} {}\n", time_text(*time), values.join(" "));
        }
        if lines.len() == MOST {
            text += "(the list goes on: only the first 100000 lines are written)\n";
        }
        std::fs::write(file, text)
    }

    /// Moves the cursor to the next time the selected signal shows this value, as typed in
    /// its radix; from the start again when there is none after the cursor.
    fn find_value(&mut self, wanted: &str) {
        let sig = self
            .selected
            .or(self.rows.iter().copied().find(|v| *v < DIVIDER));
        let (Some(store), Some(sig)) = (self.store.clone(), sig) else {
            return;
        };
        let radix = self.radix.get(&sig).or(self.all.as_ref()).cloned();
        let is =
            |v: &[u8]| shown(&store, sig, v, radix.as_deref()).eq_ignore_ascii_case(wanted.trim());
        match self.seek(&store, sig, is) {
            Some(time) => self.go_to(time),
            None => self.lines.push(format!(
                "# ** Note: {} never shows the value `{}`",
                store.sigs[sig].name,
                wanted.trim()
            )),
        }
    }

    /// The next time after the cursor, or else from the start, where a signal takes a
    /// value that `is` what is looked for. Read part by part for at most a moment: then
    /// the cursor goes to where the search is, and the same search again goes on.
    fn seek(&mut self, store: &Store, sig: usize, is: impl Fn(&[u8]) -> bool) -> Option<u64> {
        let started = std::time::Instant::now();
        for (from, to) in [(self.cursor + 1, self.now), (0, self.cursor)] {
            for (a, b) in parts(store.marks(sig), from, to) {
                if started.elapsed().as_millis() > 300 {
                    self.lines.push(format!(
                        "# ** Note: nothing until {} yet: the same again searches on",
                        time_text(a)
                    ));
                    return Some(a.saturating_sub(1));
                }
                let segs = store.window(sig, a, b, 1);
                let found = |seg: &&Seg| seg.time >= from && seg.value.as_deref().is_some_and(&is);
                if let Some(seg) = segs.iter().find(found) {
                    return Some(seg.time);
                }
            }
        }
        None
    }

    /// Moves the cursor to a time, and the view when that time is not in it.
    fn go_to(&mut self, time: u64) {
        self.cursor = time;
        let width = self.traces.unwrap_or(600.0) as f64 * self.scale;
        if (time as f64) < self.start || time as f64 > self.start + width {
            self.start = (time as f64 - width / 2.0).max(0.0);
        }
    }

    /// The run a comparison is for: where this one is, and the one it is compared with.
    fn compared_with(&self) -> Option<Compared> {
        let reference = self.reference.as_ref()?;
        Some((self.now, Arc::as_ptr(reference) as usize))
    }

    /// The List tab: the signals of the wave view as a table, a line for each time one of
    /// them changes. It holds a few hundred lines from a time on, whatever the length of
    /// the run: each line costs a look into the store for each signal.
    fn list(&mut self, ui: &mut egui::Ui) {
        let Some(store) = self.store.clone() else {
            ui.label("No design yet.");
            return;
        };
        ui.horizontal(|ui| {
            ui.label(format!("From {}", time_text(self.list_from)));
            if ui.button("From the start").clicked() {
                self.list_from = 0;
            }
            if ui.button("From the cursor").clicked() {
                self.list_from = self.cursor;
            }
            if ui.button("More lines").clicked() {
                self.list_lines += 200;
            }
            ui.label("A click on a line moves the cursor there.");
        });
        let sigs: Vec<usize> = (self.rows.iter().copied().filter(|v| *v < DIVIDER)).collect();
        if sigs.is_empty() {
            ui.label("No signal yet: the List shows those of the wave view.");
            return;
        }
        let key = (self.list_from, self.list_lines, self.row_paths(), self.now);
        if self
            .listing
            .as_ref()
            .is_none_or(|(made_for, _)| *made_for != key)
        {
            let lines = self.listed(&store, &sigs, self.list_from, self.list_lines);
            self.listing = Some((key, lines));
        }
        let Some((_, lines)) = &self.listing else {
            return;
        };
        let mut clicked = None;
        egui::ScrollArea::both().auto_shrink(false).show(ui, |ui| {
            egui::Grid::new("list").striped(true).show(ui, |ui| {
                ui.strong("Time");
                for v in &sigs {
                    ui.strong(&store.sigs[*v].name);
                }
                ui.end_row();
                for (time, values) in lines {
                    let at = egui::Label::new(egui::RichText::new(time_text(*time)).monospace());
                    if ui.add(at.sense(egui::Sense::click())).clicked() {
                        clicked = Some(*time);
                    }
                    for value in values {
                        ui.monospace(value);
                    }
                    ui.end_row();
                }
            });
        });
        if let Some(time) = clicked {
            self.cursor = time;
            let width = self.traces.unwrap_or(600.0) as f64 * self.scale;
            if (time as f64) < self.start || time as f64 > self.start + width {
                self.start = (time as f64 - width / 2.0).max(0.0);
            }
        }
    }

    /// The FSM tab: the states that an enumeration signal took in the run and the steps
    /// between them, as the run showed them; the state at the cursor is lit. It is the
    /// selected signal when that is an enumeration, the first one of the wave view if not.
    fn fsm(&mut self, ui: &mut egui::Ui) {
        let Some(store) = self.store.clone() else {
            ui.label("No design yet.");
            return;
        };
        let is_enum = |v: &usize| *v < DIVIDER && matches!(store.sigs[*v].kind, Kind::Enum(_));
        let sig = (self.selected.filter(|v| is_enum(v))).or(self
            .rows
            .iter()
            .copied()
            .find(|v| is_enum(v)));
        let Some(sig) = sig else {
            ui.label(
                "Add a signal of an enumeration type to the waves: a state of a state machine.",
            );
            return;
        };
        let Kind::Enum(of) = store.sigs[sig].kind else {
            return;
        };
        let literals = &store.enums[of as usize];
        let key = (sig, self.now);
        let fresh = (self.visits.as_ref()).is_some_and(|(made_for, _)| *made_for == key);
        if !fresh && self.visiting.is_none() {
            // Counted on a thread: a state that changes at each clock of a long run has
            // millions of changes.
            self.visiting = Some(key);
            let (store, send) = (store.clone(), self.visited.0.clone());
            std::thread::spawn(move || send.send((key, Arc::new(steps(&store, sig, key.1)))));
        }
        // What was counted last is shown until the new count is there.
        let Some((_, visits)) = self.visits.clone().filter(|v| v.0.0 == sig) else {
            ui.weak("Reading the states...");
            // The room of the diagram is kept: the panel would shrink to this line.
            ui.allocate_space(ui.available_size());
            return;
        };
        let (steps, reached) = &*visits;
        let current = store.at(sig, self.cursor).and_then(|v| v.first().copied());
        ui.horizontal(|ui| {
            ui.strong(&store.sigs[sig].name);
            ui.label(format!(
                "{} states, {} of them reached, {} steps. A click on a state moves the cursor to \
                 the next time it is entered.",
                literals.len(),
                literals
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| reached.contains(&(*i as u8)))
                    .count(),
                steps.values().sum::<usize>(),
            ));
        });
        let (area, painter) = ui.allocate_painter(ui.available_size(), egui::Sense::hover());
        let rect = area.rect;
        let (center, radius) = (
            rect.center(),
            (rect.height().min(rect.width()) / 2.0 - 30.0).max(20.0),
        );
        // The states on an ellipse, the first one at the top.
        let place = |state: u8| {
            let angle = state as f32 / literals.len().max(1) as f32 * std::f32::consts::TAU;
            let wide = (rect.width() / 2.0 - 80.0).max(radius);
            center + egui::vec2(angle.sin() * wide, -angle.cos() * radius)
        };
        let (grey, colors) = (self.colors.weak, self.colors);
        for (&(from, to), count) in steps {
            let (a, b) = (place(from), place(to));
            // Bent a little to the side, so that a step and the step back do not overlap.
            let side = (b - a).normalized().rot90() * 14.0;
            let middle = a + (b - a) / 2.0 + side;
            let bent = egui::epaint::QuadraticBezierShape::from_points_stroke(
                [a, middle + side, b],
                false,
                egui::Color32::TRANSPARENT,
                (1.0, grey),
            );
            painter.add(bent);
            let tip = a + (b - a) * 0.62 + side * 0.9;
            painter.arrow(
                tip - (b - a).normalized() * 18.0,
                (b - a).normalized() * 18.0,
                (2.0, grey),
            );
            let font = egui::FontId::proportional(10.0);
            painter.text(
                middle + side * 0.4,
                egui::Align2::CENTER_CENTER,
                count,
                font,
                grey,
            );
        }
        let mut go = None;
        for (i, literal) in literals.iter().enumerate() {
            let state = i as u8;
            let reached = reached.contains(&state);
            let hue = (i as f32 * 0.381966) % 1.0;
            // The state now stands out by its outline; one never reached has no colour.
            let (saturation, value) = colors.literal;
            let (fill, ink) = match reached {
                true => (
                    egui::ecolor::Hsva::new(hue, saturation, value, 1.0).into(),
                    colors.text,
                ),
                false => (colors.raised, colors.weak),
            };
            let font = egui::FontId::proportional(13.0);
            let text = painter.layout_no_wrap(literal.clone(), font, ink);
            let node =
                egui::Rect::from_center_size(place(state), text.size() + egui::vec2(18.0, 10.0));
            painter.rect_filled(node, 8.0, fill);
            if current == Some(state) {
                let line = egui::Stroke::new(3.0, colors.cursor);
                painter.rect_stroke(node, 8.0, line, egui::StrokeKind::Outside);
            }
            painter.galley(node.center() - text.size() / 2.0, text, ink);
            let click = ui.interact(node, ui.scope_id().with(("state", i)), egui::Sense::click());
            if click.clicked() {
                // The next time it is entered, from the start again after the last one.
                go = Some(state);
            }
        }
        if let Some(time) = go.and_then(|state| self.seek(&store, sig, |v| v[0] == state)) {
            self.go_to(time);
        }
    }

    /// The Architecture tab: the scope selected in the design tree as a diagram, its
    /// instances as blocks wired by their signals, or its data flow with the processes
    /// too. Placed by vfl-doc from the source; a double click on a block goes into it.
    fn architecture(&mut self, ui: &mut egui::Ui) {
        let Some(scope) = self.scopes.get(self.scope).map(|s| s.path.clone()) else {
            ui.label("No design yet.");
            return;
        };
        if self.blocks_asked.as_ref() != Some(&scope) && !self.busy {
            (self.blocks_asked, self.busy) = (Some(scope.clone()), true);
            let _ = self
                .commands
                .send(format!("quietly architecture {{{scope}}}\n"));
        }
        ui.horizontal(|ui| {
            let parent = scope.rsplit_once('/').map(|(up, _)| up.to_string());
            let parent = parent.and_then(|up| self.scopes.iter().position(|s| s.path == up));
            let up = ui.add_enabled_ui(parent.is_some(), |ui| {
                icon(ui, Icon::Up, "Up: the scope that holds this one")
            });
            if let (true, Some(parent)) = (up.inner.clicked(), parent) {
                self.select_scope(parent);
            }
            ui.strong(&scope);
            // A view the scope does not have cannot be chosen: its button says why.
            let made = self.blocks.as_ref().filter(|(of, _)| *of == scope);
            let has = |flow: bool| made.is_none_or(|(_, both)| both[flow as usize].is_some());
            let (blocks, flows) = (has(false), has(true));
            ui.add_enabled_ui(blocks, |ui| {
                ui.selectable_value(&mut self.flow, false, "Blocks")
                    .on_disabled_hover_text("No instance in this scope: nothing to show as blocks")
            });
            ui.add_enabled_ui(flows, |ui| {
                ui.selectable_value(&mut self.flow, true, "Data flow")
                    .on_disabled_hover_text("No process or assignment in this scope")
            });
            ui.separator();
            if ui
                .button("-")
                .on_hover_text("Smaller (Ctrl + wheel)")
                .clicked()
            {
                self.enlarged /= 1.25;
            }
            if ui
                .button(format!("{:.0}%", self.enlarged * 100.0))
                .clicked()
            {
                self.enlarged = 1.0;
            }
            if ui
                .button("+")
                .on_hover_text("Larger (Ctrl + wheel)")
                .clicked()
            {
                self.enlarged *= 1.25;
            }
            self.fit = icon(ui, Icon::Fit, "Fit: the whole diagram").clicked();
        });
        if ui.rect_contains_pointer(ui.available_rect_before_wrap()) {
            self.enlarged *= ui.input(|i| i.zoom_delta());
        }
        let made = self.blocks.as_ref().filter(|(of, _)| *of == scope);
        // A scope with one of the two only shows that one.
        if let Some((_, both)) = made
            && both[self.flow as usize].is_none()
            && both[!self.flow as usize].is_some()
        {
            self.flow = !self.flow;
        }
        let Some(diagram) = made.and_then(|(_, both)| both[self.flow as usize].clone()) else {
            ui.weak(match (made.is_some(), self.flow) {
                (false, _) => "Reading the design...",
                (true, false) => "No instance in this scope (or not a VHDL architecture).",
                (true, true) => "No process or assignment in this scope.",
            });
            // The room is kept: the panel would shrink to this line.
            ui.allocate_space(ui.available_size());
            return;
        };
        let ends = |b: &Block| ((b.x + b.w) as f32, (b.y + b.h) as f32);
        let (right, bottom) = (diagram.blocks.iter().map(ends))
            .fold((0f32, 0f32), |a, b| (a.0.max(b.0), a.1.max(b.1)));
        if self.fit {
            // The margins around the drawing do not scale.
            let room = self.viewed.2 - egui::vec2(2.0 * MARGIN, 40.0);
            self.enlarged = (room.x / right.max(1.0)).min(room.y / bottom.max(1.0));
        }
        // Under 10% nothing is left to see: a diagram that large is moved through.
        self.enlarged = self.enlarged.clamp(0.1, 2.0);
        let z = self.enlarged;
        let colors = self.colors;
        // The signals of the scope by their name, each with its value at the cursor; a
        // record is its elements (`r.count`, `r.busy`), which are signals of their own.
        let sigs = self.scopes[self.scope].sigs.clone();
        let mut signals: HashMap<String, Vec<(usize, String, String)>> = HashMap::new();
        if let Some(store) = self.store.clone() {
            for v in sigs {
                let name = store.sigs[v].name.rsplit('/').next().unwrap_or_default();
                let base = name.split('.').next().unwrap_or(name).to_ascii_lowercase();
                let radix = self.radix.get(&v).or(self.all.as_ref()).cloned();
                let value = self.value(v, radix.as_deref());
                (signals.entry(base).or_default()).push((v, name.to_string(), value));
            }
        }
        let signal = |name: &str| signals.get(&name.to_ascii_lowercase());
        let (mut enter, mut add) = (None, vec![]);
        let trace = std::cell::Cell::new(None);
        // A click on the name of a signal adds it to the waves; its menu traces it.
        let pick = |ui: &mut egui::Ui, rect: egui::Rect, name: &str, add: &mut Vec<usize>| {
            if let Some(parts) = signal(name) {
                let id = ui
                    .scope_id()
                    .with(("net", rect.min.x as i32, rect.min.y as i32));
                let values: Vec<String> = (parts.iter())
                    .map(|(_, name, value)| format!("{name} = {value}\n"))
                    .collect();
                let text = format!("{}Click to add to the waves", values.concat());
                let name = ui.interact(rect, id, egui::Sense::click());
                if name.clone().on_hover_text(text).clicked() {
                    add.extend(parts.iter().map(|part| part.0));
                }
                name.context_menu(|ui| {
                    for command in ["drivers", "readers"] {
                        if ui.button(format!("Show its {command}")).clicked() {
                            let paths: Vec<String> = (parts.iter())
                                .map(|part| format!("{{{scope}/{}}}", part.1))
                                .collect();
                            trace.set(Some(format!("{command} {}", paths.join(" "))));
                        }
                    }
                });
            }
        };
        let mut area = egui::ScrollArea::both().id_salt("architecture");
        let shown = Some((scope.clone(), self.flow));
        if self.fit {
            area = area.scroll_offset(egui::Vec2::ZERO);
        } else if self.blocks_shown != shown {
            self.blocks_shown = shown;
            // The top of the leftmost block with a title: a large diagram is mostly room.
            let titled = diagram.blocks.iter().filter(|b| b.title.is_some());
            let first = titled.min_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
            let first = first.map_or((0.0, 0.0), |b| (b.x as f32, b.y as f32));
            // The margin keeps what is left of it in view.
            area = area.scroll_offset(egui::vec2(first.0, first.1) * z);
        } else if z != self.viewed.0 {
            let (was, offset, view) = self.viewed;
            // The drawing starts after a margin that does not scale.
            let middle = view / 2.0 - egui::vec2(MARGIN, 20.0);
            let offset = (offset + middle) * (z / was) - middle;
            area = area.scroll_offset(offset.max(egui::Vec2::ZERO));
        }
        let seen = area.auto_shrink(false).show(ui, |ui| {
            let size = egui::vec2(right * z + 2.0 * MARGIN, bottom * z + 40.0);
            let (space, painter) = ui.allocate_painter(size, egui::Sense::hover());
            let origin = space.rect.min + egui::vec2(MARGIN, 20.0);
            let at = |x: f64, y: f64| origin + egui::vec2(x as f32, y as f32) * z;
            let font = egui::FontId::proportional(12.0 * z);
            let small = egui::FontId::proportional(10.5 * z);
            // As vfl-doc cuts names in its drawings; its arrows are not in the font.
            let cut = |text: &str| {
                let text = text.replace('↑', "rising").replace('↓', "falling");
                cut(&text)
            };
            fn cut(text: &str) -> String {
                match text.chars().count() > 24 {
                    true => text.chars().take(23).chain(['…']).collect(),
                    false => text.to_string(),
                }
            }
            use egui::Align2;
            for (n, block) in diagram.blocks.iter().enumerate() {
                let rect = egui::Rect::from_min_max(
                    at(block.x, block.y),
                    at(block.x + block.w, block.y + block.h),
                );
                let line = egui::Stroke::new(1.0, colors.border);
                let Some((label, unit)) = &block.title else {
                    // A port of the scope.
                    painter.rect(rect, 3.0, colors.raised, line, egui::StrokeKind::Inside);
                    let name = cut(&block.pins[0].name);
                    painter.text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        name,
                        font.clone(),
                        colors.text,
                    );
                    pick(ui, rect, &block.pins[0].name, &mut add);
                    continue;
                };
                painter.rect(rect, 3.0, colors.field, line, egui::StrokeKind::Inside);
                let head = rect.with_max_y(rect.top() + Block::HEAD as f32 * z);
                painter.rect_filled(head.shrink(1.0), 2.0, colors.raised);
                let middle = head.center().x;
                let (name, of) = (
                    egui::pos2(middle, head.top() + 10.0 * z),
                    egui::pos2(middle, head.top() + 25.0 * z),
                );
                painter.text(
                    name,
                    Align2::CENTER_CENTER,
                    cut(label),
                    font.clone(),
                    colors.text,
                );
                painter.text(
                    of,
                    Align2::CENTER_CENTER,
                    cut(unit),
                    small.clone(),
                    colors.weak,
                );
                for pin in &block.pins {
                    let (edge, inside, align) = match pin.right {
                        true => (block.x + block.w, -5.0, Align2::RIGHT_CENTER),
                        false => (block.x, 5.0, Align2::LEFT_CENTER),
                    };
                    let ends = [at(edge, pin.y), at(block.pin_x(pin), pin.y)];
                    painter.line_segment(ends, (1.0, colors.text));
                    let ink = if pin.open { colors.weak } else { colors.text };
                    painter.text(
                        at(edge + inside, pin.y),
                        align,
                        cut(&pin.name),
                        small.clone(),
                        ink,
                    );
                }
                let click =
                    ui.interact(rect, ui.scope_id().with(("block", n)), egui::Sense::click());
                if click
                    .on_hover_text(format!("{label}: {unit}"))
                    .double_clicked()
                {
                    enter = Some(label.clone());
                }
            }
            let wire = egui::Stroke::new(1.2, colors.known);
            for w in &diagram.wires {
                let ((fx, fy), tx) = (w.from, w.track);
                let ys = w.sinks.iter().map(|s| s.1);
                let (low, high) = ys.fold((fy, fy), |a, y| (a.0.min(y), a.1.max(y)));
                painter.line_segment([at(fx, fy), at(tx, fy)], wire);
                painter.line_segment([at(tx, low), at(tx, high)], wire);
                for &(sx, sy) in &w.sinks {
                    painter.line_segment([at(tx, sy), at(sx, sy)], wire);
                }
                // A dot where the wire branches.
                for y in w.sinks.iter().map(|s| s.1).chain([fy]) {
                    if y > low && y < high {
                        painter.circle_filled(at(tx, y), 2.5 * z.max(0.6), colors.known);
                    }
                }
                if w.labelled {
                    let above = at(fx + 4.0, fy - 2.0);
                    let name = painter.text(
                        above,
                        Align2::LEFT_BOTTOM,
                        cut(&w.net),
                        small.clone(),
                        colors.weak,
                    );
                    pick(ui, name, &w.net, &mut add);
                    // Its value at the cursor after its name, when short enough for the room:
                    // under the wire is where the name of the next wire goes.
                    let one = signal(&w.net).filter(|parts| parts.len() == 1);
                    if let Some((_, _, value)) = one.map(|p| &p[0]).filter(|p| p.2.len() <= 10) {
                        let after = name.right_bottom() + egui::vec2(5.0 * z, 0.0);
                        painter.text(
                            after,
                            Align2::LEFT_BOTTOM,
                            value,
                            small.clone(),
                            colors.known,
                        );
                    }
                }
            }
            for stub in &diagram.stubs {
                let (x, y) = stub.at;
                let (end, align) = match stub.right {
                    true => (x + STUB_LENGTH, Align2::LEFT_CENTER),
                    false => (x - STUB_LENGTH, Align2::RIGHT_CENTER),
                };
                painter.line_segment([at(x, y), at(end, y)], wire);
                let ink = if stub.net { colors.text } else { colors.weak };
                let beside = at(end + if stub.right { 3.0 } else { -3.0 }, y);
                let name = painter.text(beside, align, cut(&stub.label), small.clone(), ink);
                if stub.net {
                    pick(ui, name, &stub.label, &mut add);
                }
            }
        });
        self.viewed = (z, seen.state.clamped_offset(), seen.inner_rect.size());
        for v in add {
            if !self.rows.contains(&v) {
                self.rows.push(v);
            }
        }
        if let Some(command) = trace.take() {
            self.tab = Tab::Shell;
            self.send(&command);
        }
        // Into the instance: its scope in the design tree, when it has signals.
        if let Some(label) = enter {
            let inside = format!("{scope}/{label}");
            let found = self
                .scopes
                .iter()
                .position(|s| s.path.eq_ignore_ascii_case(&inside));
            // A process or an assignment of the data flow has no scope: its source line.
            let line = |(file, lines): &(String, Vec<(String, u32)>)| {
                let found = lines.iter().find(|(title, _)| *title == label)?;
                Some((file.clone(), found.1 as usize))
            };
            if let Some(found) = found {
                self.select_scope(found);
            } else if let Some((file, number)) = self.block_lines.as_ref().and_then(line) {
                self.open(&file);
                (self.jump, self.tab) = (Some(number), Tab::Source);
            }
        }
    }

    /// The Locals tab: where the run is stopped, and the variables of that process.
    fn locals(&mut self, ui: &mut egui::Ui) {
        if self.stack.is_empty() {
            ui.weak("Shown while the run is stopped at a breakpoint or after a step.");
            return;
        }
        let (mut go, mut change) = (None, None);
        // Side by side: both are short, and are read together.
        ui.columns(2, |sides| {
            let calls = egui::ScrollArea::vertical().id_salt("calls");
            calls.auto_shrink(false).show(&mut sides[0], |ui| {
                ui.strong("Call stack");
                for (i, call) in self.stack.iter().enumerate() {
                    // `name at file(line)`: a click shows the line.
                    if ui.selectable_label(false, format!("{i}: {call}")).clicked() {
                        go = call.rsplit_once(" at ").map(|(_, at)| at.to_string());
                    }
                }
            });
            let variables = egui::ScrollArea::vertical().id_salt("variables");
            variables.auto_shrink(false).show(&mut sides[1], |ui| {
                ui.strong("Variables");
                if self.locals.is_empty() {
                    ui.weak("This process has no variable.");
                }
                egui::Grid::new("locals").striped(true).show(ui, |ui| {
                    for [name, value, radix, own] in &self.locals {
                        ui.label(name);
                        let typed = self.var_edit.as_mut().filter(|(at, _)| at == name);
                        let Some((_, text)) = typed else {
                            let shown = egui::RichText::new(value).monospace();
                            let shown = egui::Label::new(shown).sense(egui::Sense::click());
                            if ui
                                .add(shown)
                                .on_hover_text("A double click changes it")
                                .double_clicked()
                            {
                                self.var_edit = Some((name.clone(), String::new()));
                            }
                            ui.end_row();
                            continue;
                        };
                        let field = egui::TextEdit::singleline(text).hint_text(radix.as_str());
                        let field = ui.add(field.desired_width(120.0));
                        if field.lost_focus() {
                            // Enter writes it; a click elsewhere or Escape gives up.
                            if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                let text = text.trim();
                                let hex =
                                    radix == "hex" && text.chars().all(|c| c.is_ascii_hexdigit());
                                let text = if hex {
                                    format!("16#{text}#")
                                } else {
                                    text.to_string()
                                };
                                // shortcut: by its own name, which finds the innermost one first
                                // when a subprogram local hides a variable of the process.
                                change = Some(format!("change {{{own}}} {{{text}}}"));
                            }
                            self.var_edit = None;
                        } else {
                            field.request_focus();
                        }
                        ui.end_row();
                    }
                });
            });
        });
        if let Some(command) = change {
            self.send(&command);
        }
        if let Some((file, line)) = go.as_deref().and_then(|at| at.rsplit_once('(')) {
            self.open(file);
            self.jump = line.trim_end_matches(')').parse().ok();
            self.tab = Tab::Source;
        }
    }

    /// The Memory tab: the elements of a memory, `MEMORY` of them from an index.
    fn memory(&mut self, ui: &mut egui::Ui) {
        if self.memories.is_empty() {
            ui.weak("This design has no memory (an array too large to show as signals).");
            return;
        }
        ui.horizontal(|ui| {
            let before = (self.chosen.clone(), self.mem_from.clone(), self.mem_radix);
            let shown = self.chosen.clone().unwrap_or_default();
            egui::ComboBox::from_id_salt("memory")
                .selected_text(shown)
                .show_ui(ui, |ui| {
                    for name in &self.memories {
                        ui.selectable_value(&mut self.chosen, Some(name.clone()), name);
                    }
                });
            ui.label("from index");
            ui.add(egui::TextEdit::singleline(&mut self.mem_from).desired_width(80.0));
            for radix in ["hex", "binary", "decimal", "unsigned"] {
                ui.selectable_value(&mut self.mem_radix, radix, radix);
            }
            self.mem_stale |=
                before != (self.chosen.clone(), self.mem_from.clone(), self.mem_radix);
        });
        // A file fills the memory or keeps it: `mem load` and `mem save`, shown in the shell.
        let mut command = None;
        ui.horizontal(|ui| {
            ui.label("File");
            let file = egui::TextEdit::singleline(&mut self.mem_file);
            ui.add(file.hint_text("rom.hex, rom.mif...").desired_width(260.0));
            if ui.button("...").on_hover_text("Choose a file").clicked()
                && let Some(file) = chosen_file("Memory file", MEMORY_FILES, false)
            {
                self.mem_file = file;
            }
            // Without a name, Load and Save ask for one in the file chooser.
            let ready = self.chosen.is_some() && !self.busy;
            let none = self.mem_file.trim().is_empty();
            let load = ui.add_enabled(ready, egui::Button::new("Load"));
            if load
                .on_hover_text("Hex or binary words, Intel HEX or MIF: told apart by the content")
                .clicked()
                && (!none
                    || chosen_file("Load a memory", MEMORY_FILES, false)
                        .map(|f| self.mem_file = f)
                        .is_some())
            {
                let (file, memory) = (self.mem_file.trim(), self.chosen.as_deref().unwrap_or(""));
                command = Some(format!("mem load -infile {{{file}}} {{{memory}}}"));
            }
            // Saved in the format that the name of the file asks for.
            let format =
                |file: &str| match &*file.rsplit('.').next().unwrap_or("").to_ascii_lowercase() {
                    "mif" => "mif",
                    "hex" | "ihex" | "ihx" => "intelhex",
                    "bin" => "bin",
                    _ => "mti",
                };
            let save = ui.add_enabled(ready, egui::Button::new("Save"));
            let what = match none {
                true => "Choose a file: written as the end of its name says".to_string(),
                false => format!(
                    "Written as {}, by the end of the name",
                    format(&self.mem_file)
                ),
            };
            if save.on_hover_text(what).clicked()
                && (!none
                    || chosen_file("Save a memory", MEMORY_FILES, true)
                        .map(|f| self.mem_file = f)
                        .is_some())
            {
                let (file, memory) = (self.mem_file.trim(), self.chosen.as_deref().unwrap_or(""));
                let format = format(file);
                command = Some(format!(
                    "mem save -outfile {{{file}}} -format {format} {{{memory}}}"
                ));
            }
        });
        if let Some(command) = command {
            self.send(&command);
        }
        if let (true, false, Some(name)) = (self.mem_stale, self.busy, &self.chosen) {
            // An index that is not a number yet: from the first element.
            let from = self.mem_from.trim().parse::<i64>().ok();
            let range = from.map_or(String::new(), |from| {
                format!("-startaddress {from} -endaddress {} ", from + MEMORY - 1)
            });
            let radix = self.mem_radix;
            let command = format!("quietly mem display {range}-format {radix} {{{name}}}\n");
            (self.mem_stale, self.mem_wait, self.busy) = (false, true, true);
            let _ = self.commands.send(command);
        }
        let mut write: Option<(String, String)> = None;
        egui::ScrollArea::both()
            .id_salt("cells")
            .auto_shrink(false)
            .show(ui, |ui| {
                egui::Grid::new("memory").striped(true).show(ui, |ui| {
                    for row in self.cells.chunks(8).take(MEMORY as usize / 8) {
                        ui.weak(&row[0][0]);
                        for cell in row {
                            let typed = self.mem_edit.as_mut().filter(|(at, _)| *at == cell[0]);
                            let Some((_, text)) = typed else {
                                let value = egui::RichText::new(&cell[1]).monospace();
                                let shown = egui::Label::new(value).sense(egui::Sense::click());
                                let shown = ui.add(shown).on_hover_text(format!(
                                    "Element {}: a double click changes it",
                                    cell[0]
                                ));
                                if shown.double_clicked() {
                                    self.mem_edit = Some((cell[0].clone(), String::new()));
                                }
                                continue;
                            };
                            let field = egui::TextEdit::singleline(text).hint_text(self.mem_radix);
                            let field = ui.add(field.desired_width(60.0));
                            if field.lost_focus() {
                                // Enter writes it; a click elsewhere or Escape gives up.
                                if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                    write = Some((cell[0].clone(), text.trim().to_string()));
                                }
                                self.mem_edit = None;
                            } else {
                                field.request_focus();
                            }
                        }
                        ui.end_row();
                    }
                });
            });
        if let (Some((at, word)), Some(name)) = (write, self.chosen.clone()) {
            // Shown in the shell, as the files are: what was done to the design is there.
            let radix = self.mem_radix;
            self.send(&format!(
                "mem load -filldata {{{word}}} -fillradix {radix} -startaddress {at} -endaddress {at} {{{name}}}"
            ));
        }
    }

    /// The Library tab: the design units of each library; a double click on an entity or
    /// a module simulates it.
    fn library(&mut self, ui: &mut egui::Ui) {
        // Listed when the tab is shown after a compilation in the session, not at each one:
        // the list costs an analysis of every source.
        let refresh = ui.button("Refresh").clicked() || self.stale;
        if (refresh || self.units.is_none()) && !self.busy {
            (self.stale, self.busy) = (false, true);
            self.units.get_or_insert_default();
            let _ = self.commands.send("quietly vdir\n".into());
        }
        let units = self.units.clone().unwrap_or_default();
        if units.is_empty() {
            ui.weak("No design unit: compile with vcom or vlog, then Refresh.");
        }
        let mut load = None;
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                for lib in units.chunk_by(|a, b| a[0] == b[0]) {
                    let name = &lib[0][0];
                    let head = egui::CollapsingHeader::new(name).default_open(true);
                    head.show(ui, |ui| {
                        for [_, kind, unit] in lib {
                            let top = kind == "ENTITY" || kind == "MODULE";
                            let text = format!("{kind} {unit}");
                            let row = ui
                                .add_enabled_ui(top, |ui| ui.selectable_label(false, text))
                                .inner;
                            if !top {
                                continue;
                            }
                            row.context_menu(|ui| {
                                if ui.button("Simulate").clicked() {
                                    load = Some(format!("vsim {name}.{unit}"));
                                }
                            });
                            if row.double_clicked() {
                                load = Some(format!("vsim {name}.{unit}"));
                            }
                        }
                    });
                }
            });
        if let Some(command) = load {
            self.send(&command);
            self.tab = Tab::Shell;
        }
    }

    /// The button that moves a pane to a window of its own, or back into the main one.
    fn detach(&mut self, tab: Tab, ui: &mut egui::Ui) {
        let out = self.detached.contains(&tab);
        let (picture, what) = match out {
            true => (Icon::Attach, "Attach: back into the main window"),
            false => (Icon::Detach, "Detach: into a window of its own"),
        };
        if icon(ui, picture, what).clicked() {
            match out {
                true => self.attach(tab),
                false => self.detached.push(tab),
            }
        }
    }

    /// Runs a script file (`do <file>`) and keeps it first among the recent ones.
    fn do_script(&mut self, file: String) {
        self.send(&format!("do {{{file}}}"));
        self.recent.retain(|f| *f != file);
        self.recent.insert(0, file.clone());
        self.recent.truncate(8);
        (self.script_file, self.tab) = (file, Tab::Shell);
    }

    /// A menu of the scripts run last: a click runs one again.
    fn recent_scripts(&mut self, ui: &mut egui::Ui) {
        if self.recent.is_empty() {
            ui.weak("No script run yet");
        }
        for file in self.recent.clone() {
            if ui.button(&file).clicked() {
                self.do_script(file);
            }
        }
    }

    /// The pane goes back into the main window; its window opens where it was next time.
    fn attach(&mut self, tab: Tab) {
        self.detached.retain(|t| *t != tab);
        if let Some(place) = self.places.iter().find(|(t, _)| *t == tab) {
            self.opens.retain(|(t, _)| *t != tab);
            self.opens.push(*place);
        }
    }

    /// The tabs at the bottom: those that are not in a window of their own.
    fn shell(&mut self, ui: &mut egui::Ui) {
        let here = |tab: &Tab, detached: &[Tab]| !detached.contains(tab);
        ui.horizontal(|ui| {
            for (tab, title) in TABS {
                if here(&tab, &self.detached) {
                    ui.selectable_value(&mut self.tab, tab, title);
                }
            }
            ui.separator();
            self.detach(self.tab, ui);
        });
        ui.separator();
        // Something asked for a tab that has its own window (a link to a source line,
        // the answer of a command): that window comes forward.
        if !here(&self.tab, &self.detached) {
            let forward = egui::ViewportCommand::Focus;
            ui.ctx()
                .send_viewport_cmd_to(pane_window(self.tab), forward);
            let left = TABS.iter().find(|(tab, _)| here(tab, &self.detached));
            self.tab = left.map_or(self.tab, |(tab, _)| *tab);
        }
        // Always drawn: the panel would shrink to the tabs.
        self.pane(self.tab, ui);
    }

    /// What a pane shows, in the main window or in its own.
    fn pane(&mut self, tab: Tab, ui: &mut egui::Ui) {
        match tab {
            Tab::Design => return self.design(ui),
            Tab::Objects => return self.objects(ui),
            Tab::Waves => return self.wave_view(ui),
            _ => {}
        }
        if tab == Tab::List {
            return self.list(ui);
        }
        if tab == Tab::Fsm {
            return self.fsm(ui);
        }
        if tab == Tab::Library {
            return self.library(ui);
        }
        if tab == Tab::Locals {
            return self.locals(ui);
        }
        if tab == Tab::Memory {
            return self.memory(ui);
        }
        if tab == Tab::Architecture {
            return self.architecture(ui);
        }
        if tab == Tab::Source {
            return self.source_view(ui);
        }
        if tab == Tab::Script {
            ui.horizontal(|ui| {
                if ui.button("Run the script").clicked() {
                    let script = self.script.clone();
                    self.send(&script);
                    self.tab = Tab::Shell;
                }
                ui.separator();
                ui.label("File:");
                ui.add(egui::TextEdit::singleline(&mut self.script_file).desired_width(300.0));
                if ui.button("...").on_hover_text("Choose a file").clicked()
                    && let Some(file) = script_file()
                {
                    self.script_file = file;
                }
                ui.menu_button("Recent", |ui| self.recent_scripts(ui));
                if ui.button("Open").clicked() {
                    match std::fs::read_to_string(&self.script_file) {
                        Ok(text) => self.script = text,
                        Err(e) => self
                            .lines
                            .push(format!("# ** Error: {}: {e}", self.script_file)),
                    }
                }
                if ui.button("Save").clicked()
                    && let Err(e) = std::fs::write(&self.script_file, &self.script)
                {
                    self.lines
                        .push(format!("# ** Error: {}: {e}", self.script_file));
                }
                if ui
                    .button("Do the file")
                    .on_hover_text("do <file>")
                    .clicked()
                {
                    self.do_script(self.script_file.clone());
                }
            });
            egui::ScrollArea::vertical()
                .auto_shrink(false)
                .show(ui, |ui| {
                    let editor = egui::TextEdit::multiline(&mut self.script).code_editor();
                    ui.add_sized(ui.available_size(), editor.hint_text("Tcl commands"));
                });
            return;
        }
        // The command line stays at the bottom, the transcript takes the rest.
        egui::Panel::bottom("command").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.monospace("VSIM>");
                let line = egui::TextEdit::singleline(&mut self.input)
                    .font(egui::TextStyle::Monospace)
                    .desired_width(f32::INFINITY)
                    .hint_text("A Tcl command: run 100 ns, examine /top/sig, do file.do...");
                let line = ui.add(line);
                if line.has_focus() {
                    let up = ui.input(|i| i.key_pressed(egui::Key::ArrowUp));
                    let down = ui.input(|i| i.key_pressed(egui::Key::ArrowDown));
                    if up || down {
                        let last = self.history.len();
                        self.recall = if up {
                            self.recall.saturating_sub(1)
                        } else {
                            self.recall + 1
                        };
                        self.recall = self.recall.min(last);
                        self.input = self.history.get(self.recall).cloned().unwrap_or_default();
                    }
                }
                if line.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    let command = std::mem::take(&mut self.input);
                    self.send(&command);
                    if !command.trim().is_empty() {
                        self.history.push(command);
                    }
                    self.recall = self.history.len();
                    line.request_focus();
                }
            });
        });
        let row = ui.text_style_height(&egui::TextStyle::Monospace);
        let transcript = egui::ScrollArea::vertical()
            .auto_shrink(false)
            .stick_to_bottom(true);
        let mut show = None;
        transcript.show_rows(ui, row, self.lines.len(), |ui, rows| {
            for line in &self.lines[rows] {
                let text = egui::RichText::new(line).monospace();
                // A message tells where it comes from: a click shows that line.
                if let Some((file, number)) = source_line(line) {
                    let link = egui::Label::new(text.underline()).sense(egui::Sense::click());
                    if ui.add(link).on_hover_text("Shows the line").clicked() {
                        show = Some((file.to_string(), number));
                    }
                    continue;
                }
                // What went wrong is not to be missed among the notes.
                ui.label(match line.strip_prefix("# ** ") {
                    Some(l) if l.starts_with("Error") || l.starts_with("Fatal") => {
                        text.color(self.colors.unknown)
                    }
                    Some(l) if l.starts_with("Warning") => text.color(self.colors.warning),
                    _ => text,
                });
            }
        });
        if let Some((file, number)) = show {
            self.open(&file);
            (self.jump, self.tab) = (Some(number), Tab::Source);
        }
    }

    fn wave_view(&mut self, ui: &mut egui::Ui) {
        let (mut remove, mut moved, mut locate, mut divide) = (None, None, None, None);
        let mut trace = None;
        let mut drop = None;
        // Names are dragged and double clicked: selecting their text would get in the way.
        ui.style_mut().interaction.selectable_labels = false;
        let line = (2.0, self.colors.cursor);
        ui.horizontal(|ui| {
            let layout = egui::Layout::left_to_right(egui::Align::Center);
            ui.allocate_ui_with_layout(
                egui::vec2(self.layout.names, self.layout.row),
                layout,
                |ui| {
                    ui.set_min_size(egui::vec2(self.layout.names, self.layout.row));
                    ui.label("Signal");
                    ui.toggle_value(&mut self.short, "short names")
                        .on_hover_text("Signal names without their path");
                    ui.toggle_value(&mut self.fill, "fill")
                        .on_hover_text("Few signals: their rows grow to fill the height");
                },
            );
            let layout = egui::Layout::left_to_right(egui::Align::Center);
            ui.allocate_ui_with_layout(
                egui::vec2(self.layout.values, self.layout.row),
                layout,
                |ui| {
                    ui.set_min_size(egui::vec2(self.layout.values, self.layout.row));
                    ui.label("Value");
                    self.detach(Tab::Waves, ui);
                },
            );
            let size = egui::vec2(ui.available_width(), self.layout.row);
            let (ruler, painter) = ui.allocate_painter(size, egui::Sense::click_and_drag());
            self.traces = Some(ruler.rect.width());
            self.ruler(&painter, ruler.rect);
            // A drag on the ruler zooms to the times it covers.
            let at = ruler.interact_pointer_pos().map(|p| p.x);
            match (ruler.dragged() || ruler.drag_stopped(), at, self.range) {
                (true, Some(x), range) => {
                    let pressed = ui.input(|i| i.pointer.press_origin());
                    let from = range.map_or(pressed.map_or(x, |p| p.x), |r| r.0);
                    self.range = Some((from, x));
                    let band = egui::Rect::from_x_y_ranges(
                        from.min(x)..=from.max(x),
                        ruler.rect.y_range(),
                    );
                    painter.rect_filled(band, 0.0, self.colors.accent.gamma_multiply(0.25));
                }
                _ => self.pointer(ui, &ruler, None),
            }
            let dragged = self.range.take_if(|_| ruler.drag_stopped());
            if let Some((from, to)) = dragged
                && (to - from).abs() > 3.0
            {
                let left = (from.min(to) - ruler.rect.left()) as f64;
                self.start += left * self.scale;
                self.scale =
                    (self.scale * (to - from).abs() as f64 / ruler.rect.width() as f64).max(1e-3);
            }
        });
        ui.separator();
        // How many rows of traces are drawn, a curve for the three it takes.
        let mut units = 0.0;
        let seen = egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                let mut hidden = false;
                // Where a row that is dragged would land: before the row under the pointer.
                let pointer = ui.input(|i| i.pointer.interact_pos());
                let pointer = pointer.filter(|_| self.drag.is_some());
                let under =
                    |rect: egui::Rect| pointer.is_some_and(|p| rect.y_range().contains(p.y));
                for (n, &v) in self.rows.clone().iter().enumerate() {
                    let Some(store) = self.store.clone() else {
                        break;
                    };
                    if v < DIVIDER && hidden {
                        continue;
                    }
                    if v >= DIVIDER {
                        hidden = self.folded.contains(&v);
                        let sign = if hidden { '+' } else { '-' };
                        let title = format!("{sign} {}", self.dividers[v - DIVIDER]);
                        let title = egui::RichText::new(title).strong();
                        let title = ui.horizontal(|ui| {
                            let sense = egui::Sense::click_and_drag();
                            let title = ui.add(egui::Label::new(title).sense(sense));
                            ui.add(egui::Separator::default().horizontal());
                            title
                        });
                        if under(title.response.rect) {
                            drop = Some(n);
                            ui.painter().hline(
                                title.response.rect.x_range(),
                                title.response.rect.top(),
                                line,
                            );
                        }
                        let title = title
                            .inner
                            .on_hover_text("Click folds or shows its signals; drag moves it");
                        if title.drag_started() {
                            self.drag = Some(n);
                        }
                        if title.clicked() && !self.folded.remove(&v) {
                            self.folded.insert(v);
                        }
                        // A click in the text field must not close the menu: it closes on
                        // Enter, on its buttons and on a click elsewhere.
                        let menu = egui::Popup::context_menu(&title)
                            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
                        menu.show(|ui| {
                            let name = ui.text_edit_singleline(&mut self.dividers[v - DIVIDER]);
                            if name.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                ui.close();
                            }
                            if ui.button("Move up").clicked() && n > 0 {
                                moved = Some((n, n - 1));
                                ui.close();
                            }
                            if ui.button("Move down").clicked() && n + 1 < self.rows.len() {
                                moved = Some((n, n + 1));
                                ui.close();
                            }
                            if ui.button("Remove").clicked() {
                                remove = Some(v);
                                ui.close();
                            }
                        });
                        continue;
                    }
                    let sig = &store.sigs[v];
                    // shortcut: no rows for the bits of memories; a list that scrolls on its
                    // own when someone needs them.
                    let vector = sig.kind == Kind::Logic && (2..=256).contains(&sig.len);
                    let bits = if vector && self.expanded.contains(&v) {
                        sig.len
                    } else {
                        0
                    };
                    let row = ui.horizontal(|ui| {
                        let path = &store.sigs[v].name;
                        let sign = match (vector, bits) {
                            (false, _) => "",
                            (true, 0) => "+ ",
                            (true, _) => "- ",
                        };
                        // The full path is in the hover text.
                        let label = match self.short {
                            true => path.rsplit('/').next().unwrap_or(path),
                            false => path,
                        };
                        let mut text = egui::RichText::new(format!("{sign}{label}"));
                        if self.selection.contains(&v) {
                            text = text.background_color(ui.visuals().selection.bg_fill);
                        }
                        let name = egui::Label::new(text)
                            .truncate()
                            .sense(egui::Sense::click_and_drag());
                        let name =
                            cell(ui, (self.layout.names, self.tall), name).on_hover_text(path);
                        if name.clicked() {
                            let (more, range) =
                                ui.input(|i| (i.modifiers.command, i.modifiers.shift));
                            let from = self.selected.filter(|_| range);
                            let from = from.and_then(|s| self.rows.iter().position(|r| *r == s));
                            match from {
                                // Shift: all the signals from the last one clicked to this one.
                                Some(from) => {
                                    let between = &self.rows[from.min(n)..=from.max(n)];
                                    self.selection
                                        .extend(between.iter().filter(|v| **v < DIVIDER));
                                }
                                None if more && self.selection.contains(&v) => {
                                    self.selection.remove(&v);
                                }
                                None if more => _ = self.selection.insert(v),
                                None => self.selection = [v].into(),
                            }
                            if from.is_none() {
                                self.selected = Some(v).filter(|v| self.selection.contains(v));
                            }
                        }
                        if name.drag_started() {
                            self.drag = Some(n);
                        }
                        if name.double_clicked() && vector && !self.expanded.remove(&v) {
                            self.expanded.insert(v);
                        }
                        name.context_menu(|ui| {
                            ui.menu_button("Radix", |ui| {
                                let radixes =
                                    ["hex", "binary", "octal", "decimal", "unsigned", "symbolic"];
                                for radix in radixes {
                                    let chosen = self.radix.get(&v).is_some_and(|r| r == radix);
                                    if ui.radio(chosen, radix).clicked() {
                                        self.set_radix(Some(v), Some(radix));
                                    }
                                }
                                if ui.button("Default").clicked() {
                                    self.set_radix(Some(v), None);
                                }
                            });
                            // As `-format analog`: the numbers as a curve.
                            let mut curve = self.analog.contains(&v);
                            if ui.checkbox(&mut curve, "Curve (analog)").clicked() {
                                for v in self.targets(Some(v)) {
                                    match curve {
                                        true => self.analog.insert(v),
                                        false => self.analog.remove(&v),
                                    };
                                }
                            }
                            ui.menu_button("Colour", |ui| {
                                let dark = ui.visuals().dark_mode;
                                let mut picked = None;
                                for (name, ..) in TINTS {
                                    let chosen = self.tints.get(&v).is_some_and(|t| t == name);
                                    let color = tint(name, dark).unwrap_or_default();
                                    let text = egui::RichText::new(name);
                                    if ui.radio(chosen, text.color(color)).clicked() {
                                        picked = Some(Some(name));
                                    }
                                }
                                if ui.button("Default").clicked() {
                                    picked = Some(None);
                                }
                                for v in picked.map_or(vec![], |_| self.targets(Some(v))) {
                                    match picked.flatten() {
                                        Some(name) => self.tints.insert(v, name.to_string()),
                                        None => self.tints.remove(&v),
                                    };
                                }
                            });
                            if ui.button("Move up").clicked() && n > 0 {
                                moved = Some((n, n - 1));
                            }
                            if ui.button("Move down").clicked() && n + 1 < self.rows.len() {
                                moved = Some((n, n + 1));
                            }
                            if vector && ui.button("Show or hide its bits").clicked() {
                                let _ = !self.expanded.remove(&v) && self.expanded.insert(v);
                            }
                            if ui.button("Copy value").clicked() {
                                let radix = self.radix.get(&v).or(self.all.as_ref()).cloned();
                                ui.ctx().copy_text(self.value(v, radix.as_deref()));
                            }
                            if ui.button("Copy path").clicked() {
                                ui.ctx().copy_text(path.clone());
                            }
                            if ui.button("Divider above").clicked() {
                                divide = Some(n);
                            }
                            if ui.button("Show in Design").clicked() {
                                locate = Some(v);
                            }
                            // The processes that assign it or wait on it, in the shell:
                            // a click on one shows its source.
                            for command in ["drivers", "readers"] {
                                if ui.button(format!("Show its {command}")).clicked() {
                                    trace = Some(format!("{command} {path}"));
                                }
                            }
                            if ui.button("Remove").clicked() {
                                remove = Some(v);
                            }
                        });
                        let radix = self.radix.get(&v).or(self.all.as_ref()).cloned();
                        let value = self.value(v, radix.as_deref());
                        let side = if self.layout.right { -1.0 } else { 1.0 };
                        let size = (side * self.layout.values, self.tall);
                        cell(ui, size, egui::Label::new(value).truncate());
                        // A curve needs room to be read.
                        let tall = if self.analog.contains(&v) { 3.0 } else { 1.0 };
                        units += tall;
                        let size = egui::vec2(ui.available_width(), self.tall * tall);
                        let (trace, painter) =
                            ui.allocate_painter(size, egui::Sense::click_and_drag());
                        if ui.is_rect_visible(trace.rect) {
                            self.trace(&painter, trace.rect, &store, v, None);
                        }
                        self.pointer(ui, &trace, Some(v));
                        if let Some(at) = trace.hover_pos() {
                            let time = (at.x - trace.rect.left()) as f64 * self.scale;
                            let time = (self.start + time).max(0.0) as u64;
                            let value = store.at(v, time);
                            let value = value.map_or(String::new(), |value| {
                                shown(&store, v, &value, radix.as_deref())
                            });
                            trace.on_hover_text_at_pointer(format!("{value}\n{}", time_text(time)));
                        }
                    });
                    if under(row.response.rect) {
                        drop = Some(n);
                        ui.painter().hline(
                            row.response.rect.x_range(),
                            row.response.rect.top(),
                            line,
                        );
                    }
                    let values = self.value(v, Some("binary"));
                    for bit in 0..bits {
                        ui.horizontal(|ui| {
                            let index = match sig.down {
                                true => sig.left - bit as i64,
                                false => sig.left + bit as i64,
                            };
                            let name = format!("      ({index})");
                            cell(ui, (self.layout.names, self.tall), egui::Label::new(name));
                            let value = values.chars().nth(bit).map(String::from);
                            cell(
                                ui,
                                (self.layout.values, self.tall),
                                egui::Label::new(value.unwrap_or_default()),
                            );
                            units += 1.0;
                            let size = egui::vec2(ui.available_width(), self.tall);
                            let (trace, painter) =
                                ui.allocate_painter(size, egui::Sense::click_and_drag());
                            if ui.is_rect_visible(trace.rect) {
                                self.trace(&painter, trace.rect, &store, v, Some(bit));
                            }
                            self.pointer(ui, &trace, Some(v));
                        });
                    }
                }
                if ui.input(|i| i.pointer.any_released())
                    && let Some(from) = self.drag.take()
                    && let Some(to) = drop.filter(|to| *to != from)
                {
                    // A selected row takes the other selected ones with it, in their order.
                    let (row, target) = (self.rows[from], self.rows[to]);
                    let moving = match self.selection.contains(&row) {
                        true => (self.rows.iter().copied())
                            .filter(|v| self.selection.contains(v))
                            .collect(),
                        false => vec![row],
                    };
                    if !moving.contains(&target) {
                        self.rows.retain(|v| !moving.contains(v));
                        let at = self.rows.iter().position(|v| *v == target).unwrap_or(0);
                        // Dragged down, they land after the row under the pointer.
                        let at = at + usize::from(from < to);
                        self.rows.splice(at..at, moving);
                    }
                }
                if self.rows.is_empty() {
                    ui.label("No signal yet: double click one in Objects, or `add wave <signal>`.");
                }
            });
        let (drawn, room) = (seen.content_size.y, seen.inner_rect.height());
        self.tall = filling(self.fill, self.layout.row, self.tall, units, drawn, room);
        if let Some(row) = remove {
            self.remove(Some(row));
        }
        if let Some(n) = divide {
            self.rows.insert(n, DIVIDER + self.dividers.len());
            self.dividers
                .push(format!("Divider {}", self.dividers.len() + 1));
        }
        if let Some((from, to)) = moved {
            self.rows.swap(from, to);
        }
        if let Some(command) = trace {
            self.tab = Tab::Shell;
            self.send(&command);
        }
        if let Some(sig) = locate {
            self.show_in_design(sig);
        }
    }

    /// A click sets the cursor; the wheel moves in time, and zooms with Ctrl.
    fn pointer(&mut self, ui: &egui::Ui, area: &egui::Response, sig: Option<usize>) {
        let time = |x: f32, app: &Self| app.start + (x - area.rect.left()) as f64 * app.scale;
        if let Some(at) = area.interact_pointer_pos() {
            let at = time(at.x, self).max(0.0) as u64;
            // On a trace, a change of its signal that is near enough takes the cursor.
            let reach = (self.layout.snap as f64 * self.scale) as u64;
            let edges = sig.zip(self.store.as_ref()).map(|(sig, store)| {
                // `edge` looks strictly before or after: the change at `at` itself counts.
                [store.edge(sig, at + 1, false), store.edge(sig, at, true)]
            });
            let at = snapped(at, edges.unwrap_or_default(), reach);
            match ui.input(|i| i.modifiers.shift) {
                true => self.marker = Some(at),
                false => self.cursor = at,
            }
        }
        if let Some(at) = area.hover_pos() {
            let (zoom, scroll) = ui.input(|i| (i.zoom_delta() as f64, i.smooth_scroll_delta.x));
            if zoom != 1.0 {
                let under = time(at.x, self);
                self.scale = (self.scale / zoom).max(1e-3);
                self.start = under - (at.x - area.rect.left()) as f64 * self.scale;
            }
            self.start -= scroll as f64 * self.scale;
        }
        self.start = self.start.max(0.0);
    }

    fn x(&self, rect: egui::Rect, time: u64) -> f32 {
        rect.left() + ((time as f64 - self.start) / self.scale) as f32
    }

    /// Where the time scale has its ticks: a tick every 1, 2 or 5 times a power of ten,
    /// at least 90 points apart.
    fn ticks(&self, rect: egui::Rect) -> Vec<u64> {
        let least = 90.0 * self.scale;
        let power = 10f64.powf(least.log10().floor());
        let step = [1.0, 2.0, 5.0, 10.0].map(|m| m * power);
        let step = step
            .into_iter()
            .find(|s| *s >= least)
            .unwrap_or(power * 10.0)
            .max(1.0);
        let mut time = (self.start.max(0.0) / step).ceil() * step;
        let mut ticks = vec![];
        while self.x(rect, time as u64) < rect.right() {
            ticks.push(time as u64);
            time += step;
        }
        ticks
    }

    fn ruler(&self, painter: &egui::Painter, rect: egui::Rect) {
        let color = painter.ctx().global_style().visuals.weak_text_color();
        for time in self.ticks(rect) {
            let x = self.x(rect, time);
            painter.vline(x, rect.bottom() - 5.0..=rect.bottom(), (1.0, color));
            let at = egui::pos2(x + 3.0, rect.top());
            let font = egui::FontId::monospace(11.0);
            let text = time_in(time, self.layout.unit);
            painter.text(at, egui::Align2::LEFT_TOP, text, font, color);
        }
        self.cursor_line(painter, rect);
    }

    /// Where a signal differs from the run that is compared with, if there is one and it
    /// has the signal.
    fn differs(&mut self, sig: usize) -> Option<Differ> {
        let (store, reference) = (self.store.clone()?, self.reference.clone()?);
        if let Some(known) = self.differ.get(&sig) {
            return known.clone();
        }
        if !self.comparing.insert(sig) {
            return None;
        }
        let name = &store.sigs[sig].name;
        let theirs = reference.sigs.iter().position(|s| s.name == *name);
        let theirs = theirs.filter(|t| reference.sigs[*t].len == store.sigs[sig].len);
        let (Some(theirs), Some(made)) = (theirs, self.compared_with()) else {
            self.comparing.remove(&sig);
            self.differ.insert(sig, None);
            return None;
        };
        // Compared on a thread, shown when it is done: nothing waits for a long signal.
        let (end, send) = (self.now.min(reference.now()), self.compared.0.clone());
        std::thread::spawn(move || {
            let found = compare(&store, sig, &reference, theirs, end);
            send.send((sig, made, Arc::new(found)))
        });
        None
    }

    /// Moves the cursor to the next or the last difference of the signals of the wave view.
    fn difference(&mut self, after: bool) {
        let rows: Vec<usize> = (self.rows.iter().copied().filter(|v| *v < DIVIDER)).collect();
        let all = rows.into_iter().filter_map(|v| self.differs(v));
        let starts: Vec<u64> = all
            .flat_map(|d| d.iter().map(|d| d.0).collect::<Vec<_>>())
            .collect();
        let found = match after {
            true => starts.iter().filter(|t| **t > self.cursor).min(),
            false => starts.iter().filter(|t| **t < self.cursor).max(),
        };
        match found {
            Some(&time) => {
                self.cursor = time;
                let width = self.traces.unwrap_or(600.0) as f64 * self.scale;
                if (time as f64) < self.start || time as f64 > self.start + width {
                    self.start = (time as f64 - width / 2.0).max(0.0);
                }
            }
            None => self.lines.push(format!(
                "# No difference {} the cursor in the signals of the wave view ({} in all).",
                if after { "after" } else { "before" },
                starts.len()
            )),
        }
    }

    fn cursor_line(&self, painter: &egui::Painter, rect: egui::Rect) {
        let marker = (self.marker).map(|at| (at, self.colors.marker));
        for (time, color) in marker
            .into_iter()
            .chain([(self.cursor, self.colors.cursor)])
        {
            let x = self.x(rect, time);
            if rect.x_range().contains(x) {
                painter.vline(x, rect.y_range(), (1.0, color));
            }
        }
    }

    fn trace(
        &mut self,
        painter: &egui::Painter,
        rect: egui::Rect,
        store: &Store,
        v: usize,
        part: Option<usize>,
    ) {
        let colors = self.colors;
        let (red, blue) = (colors.unknown, colors.floating);
        let dark = painter.ctx().global_style().visuals.dark_mode;
        let tinted = self.tints.get(&v).and_then(|name| tint(name, dark));
        let green = tinted.unwrap_or(colors.known);
        // The ticks of the time scale go on, faintly, behind the waves.
        for time in self.ticks(rect) {
            painter.vline(self.x(rect, time), rect.y_range(), (1.0, colors.grid));
        }
        let (top, bottom) = (rect.top() + 3.0, rect.bottom() - 3.0);
        let end = self.x(rect, self.end()).min(rect.right());
        // What the store has for this view, read once for as long as neither changes.
        let first = self.start.max(0.0) as u64;
        let last = (self.start + rect.width() as f64 * self.scale) as u64;
        let view = (
            first,
            last.min(self.end()),
            (self.scale.ceil() as u64).max(1),
        );
        let segs = match self.traces_read.get(&v) {
            Some((read, segs)) if *read == view => segs.clone(),
            _ => {
                let segs = Rc::new(store.window(v, view.0, view.1, view.2));
                self.traces_read.insert(v, (view, segs.clone()));
                segs
            }
        };
        let sig = &store.sigs[v];
        let bit = part.is_some() || sig.kind == Kind::Logic && sig.len == 1;
        let analog = !bit && self.analog.contains(&v);
        if analog {
            // How a vector counts: as its radix says (`decimal` signed, `unsigned`), else
            // as its type does. A real is the number that its text shows.
            let radix = self.radix.get(&v).or(self.all.as_ref());
            let radix = match (&sig.kind, radix.map(String::as_str)) {
                (Kind::Real, _) => "symbolic",
                (Kind::Logic, Some("decimal")) | (Kind::Int, _) => "decimal",
                (Kind::Logic, Some("unsigned")) => "unsigned",
                (Kind::Logic, _) if sig.signed => "decimal",
                _ => "unsigned",
            };
            // The numbers of the view, the lowest at the bottom and the highest at the top.
            let number = |seg: &Seg| {
                let value = seg.value.as_ref()?;
                shown(store, v, value, Some(radix)).parse::<f64>().ok()
            };
            let numbers: Vec<Option<f64>> = segs.iter().map(number).collect();
            let known = || numbers.iter().flatten().copied();
            let range = (
                known().fold(f64::MAX, f64::min),
                known().fold(f64::MIN, f64::max),
            );
            let mut before: Option<f32> = None;
            for (i, (seg, number)) in segs.iter().zip(&numbers).enumerate() {
                let from = self.x(rect, seg.time).max(rect.left());
                let to = segs.get(i + 1);
                let to = to.map_or(end, |next| self.x(rect, next.time).min(rect.right()));
                let Some(number) = number else {
                    // Many changes in a point, or no number (`X`): a band.
                    let band =
                        egui::Rect::from_min_max(egui::pos2(from, top), egui::pos2(to, bottom));
                    let color = if seg.value.is_some() { red } else { green };
                    painter.rect_filled(band, 0.0, color.gamma_multiply(0.4));
                    before = None;
                    continue;
                };
                let y = level(*number, range, (top, bottom));
                if let Some(before) = before {
                    painter.vline(from, before.min(y)..=before.max(y), (1.5, green));
                }
                painter.hline(from..=to, y, (1.5, green));
                before = Some(y);
            }
        }
        let mut last = None;
        for (i, seg) in segs.iter().enumerate().filter(|_| !analog) {
            let from = self.x(rect, seg.time).max(rect.left());
            let to = segs.get(i + 1);
            let to = to.map_or(end, |next| self.x(rect, next.time).min(rect.right()));
            let Some(value) = &seg.value else {
                // Changes closer than a point: a band.
                let band = egui::Rect::from_min_max(egui::pos2(from, top), egui::pos2(to, bottom));
                painter.rect_filled(band, 0.0, green.gamma_multiply(0.6));
                continue;
            };
            // One bit of the vector: an edge only where that bit changes.
            let value = match part {
                Some(part) => &value[part.min(value.len() - 1)..][..1],
                None => value,
            };
            let same = part.is_some() && last == Some(value[0]);
            last = Some(value[0]);
            let logic = sig.kind == Kind::Logic;
            let color = match value {
                v if logic && v.iter().all(|b| *b == 4) => blue,
                v if logic && !v.iter().all(|b| matches!(b, 2 | 3 | 6 | 7)) => red,
                _ => green,
            };
            if !same && (seg.many || seg.time > first) {
                painter.vline(from, top..=bottom, (1.0, color));
            }
            if bit {
                let y = match value[0] {
                    3 | 7 => top,
                    2 | 6 => bottom,
                    _ => (top + bottom) / 2.0,
                };
                painter.hline(from..=to, y, (1.5, color));
            } else {
                // Each literal of an enumeration has a colour of its own: the states of a
                // state machine tell apart also where their names have no room.
                if let (Kind::Enum(_), Some(&position)) = (&sig.kind, value.first()) {
                    let hue = (position as f32 * 0.381966) % 1.0;
                    let fill =
                        egui::ecolor::Hsva::new(hue, colors.literal.0, colors.literal.1, 1.0);
                    let band =
                        egui::Rect::from_min_max(egui::pos2(from, top), egui::pos2(to, bottom));
                    painter.rect_filled(band, 0.0, fill);
                }
                painter.hline(from..=to, top, (1.0, color));
                painter.hline(from..=to, bottom, (1.0, color));
                if to - from > 14.0 {
                    let clip =
                        egui::Rect::from_min_max(egui::pos2(from, top), egui::pos2(to, bottom));
                    let at = egui::pos2(from + 4.0, rect.center().y);
                    let font = egui::FontId::monospace(11.0);
                    let white = colors.text;
                    (painter.with_clip_rect(clip)).text(
                        at,
                        egui::Align2::LEFT_CENTER,
                        shown(
                            store,
                            v,
                            value,
                            self.radix.get(&v).or(self.all.as_ref()).map(String::as_str),
                        ),
                        font,
                        white,
                    );
                }
            }
        }
        if let Some(differ) = self.differs(v) {
            let red = egui::Color32::from_rgba_unmultiplied(255, 60, 60, 90);
            let (from, to) = (view.0, view.1);
            let shown = differ.partition_point(|d| d.1 <= from);
            for (start, end) in differ[shown..].iter().take_while(|d| d.0 < to) {
                let left = self.x(rect, *start).max(rect.left());
                // A point wide at least: a difference of a moment shows zoomed out too.
                let right = self.x(rect, *end).min(rect.right()).max(left + 1.5);
                let band = egui::Rect::from_min_max(
                    egui::pos2(left, rect.top()),
                    egui::pos2(right, rect.bottom()),
                );
                painter.rect_filled(band, 0.0, red);
            }
        }
        self.cursor_line(painter, rect);
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.take_notes(ui.ctx());
        self.keys(ui.ctx());
        self.colors = palette(ui.visuals().dark_mode);
        // A preference changed: kept for the next time.
        let theme = match ui.ctx().options(|o| o.theme_preference) {
            egui::ThemePreference::Dark => "dark",
            egui::ThemePreference::Light => "light",
            egui::ThemePreference::System => "system",
        };
        let short = if self.short { "short\n" } else { "" };
        let short = format!("{short}{}", if self.fill { "" } else { "fixed rows\n" });
        let place = |tab: &Tab| self.places.iter().find(|(t, _)| t == tab);
        let out: String = (self.detached.iter())
            .map(|tab| match place(tab) {
                Some((_, [x, y, w, h])) => format!("out {tab:?} {x:.0} {y:.0} {w:.0} {h:.0}\n"),
                None => format!("out {tab:?}\n"),
            })
            .collect();
        let scripts: String = self
            .recent
            .iter()
            .map(|f| format!("script {f}\n"))
            .collect();
        let kept = format!("{theme}\n{short}scale {:.2}\n{out}{scripts}", self.enlarged);
        // Not while the pointer changes the scale: one write when it is done.
        if kept != self.kept && !ui.input(|i| i.pointer.any_down() || i.modifiers.command) {
            if let Some(file) = theme_file() {
                let _ = file.parent().map(std::fs::create_dir_all);
                let _ = std::fs::write(file, &kept);
            }
            self.kept = kept;
        }
        egui::Panel::top("toolbar").show(ui, |ui| self.toolbar(ui));
        // A pane in a window of its own leaves its room to the others.
        let here = |app: &Self, tab: Tab| !app.detached.contains(&tab);
        if TABS.iter().any(|(tab, _)| here(self, *tab)) {
            let shell = egui::Panel::bottom("shell")
                .resizable(true)
                .default_size(260.0);
            shell.show(ui, |ui| self.shell(ui));
        }
        let (design, objects) = (here(self, Tab::Design), here(self, Tab::Objects));
        if design || objects {
            let side = egui::Panel::left("objects")
                .resizable(true)
                .default_size(260.0);
            side.show(ui, |ui| match (design, objects) {
                (true, true) => {
                    let design = egui::Panel::top("design").resizable(true);
                    design.default_size(240.0).show(ui, |ui| self.design(ui));
                    self.objects(ui)
                }
                (true, false) => self.design(ui),
                _ => self.objects(ui),
            });
        }
        egui::CentralPanel::default().show(ui, |ui| match here(self, Tab::Waves) {
            true => self.wave_view(ui),
            false => {
                ui.horizontal(|ui| {
                    ui.weak("The waves are in a window of their own.");
                    self.detach(Tab::Waves, ui);
                });
            }
        });
        for tab in self.detached.clone() {
            let title = TABS.iter().find(|(t, _)| *t == tab);
            let title = title.map_or(format!("{tab:?}"), |(_, title)| title.to_string());
            // Where it was the last time; the system chooses on a first opening.
            let opens = self.opens.iter().find(|(t, _)| *t == tab);
            let [x, y, w, h] = opens.map_or([f32::NAN, f32::NAN, 900.0, 500.0], |(_, at)| *at);
            let mut window = egui::ViewportBuilder::default()
                .with_title(format!("vdbg - {title}"))
                .with_inner_size([w, h]);
            if x.is_finite() {
                window = window.with_position([x, y]);
            }
            let ctx = ui.ctx().clone();
            ctx.show_viewport_immediate(pane_window(tab), window, |ui, _| {
                egui::CentralPanel::default().show(ui, |ui| {
                    // The three panes above the tabs have the button in their title.
                    if TABS.iter().any(|(t, _)| *t == tab) {
                        ui.horizontal(|ui| {
                            ui.strong(&title);
                            self.detach(tab, ui);
                        });
                        ui.separator();
                    }
                    self.pane(tab, ui);
                });
                // Kept for the file of preferences (systems such as Wayland do not tell it).
                let (outer, inner) =
                    ui.input(|i| (i.viewport().outer_rect, i.viewport().inner_rect));
                if let (Some(outer), Some(inner)) = (outer, inner) {
                    let at = [outer.min.x, outer.min.y, inner.width(), inner.height()];
                    self.places.retain(|(t, _)| *t != tab);
                    self.places.push((tab, at));
                }
                // Closed as a window: the pane goes back where it was.
                if ui.input(|i| i.viewport().close_requested()) {
                    self.attach(tab);
                }
            });
        }
        self.save_setup();
    }
}

/// Opens the window and runs `session` on a thread of its own, with the lines that the
/// shell sends: the code the session ended with. An error when no window can be opened.
pub fn run(
    session: impl FnOnce(mpsc::Receiver<String>) -> u8 + Send + 'static,
) -> Result<u8, String> {
    let shared = Arc::new(Mutex::new(Shared::default()));
    let mut session = Some(session);
    let size = egui::ViewportBuilder::default().with_inner_size([1280.0, 800.0]);
    let options = eframe::NativeOptions {
        viewport: size.with_title("vdbg"),
        ..Default::default()
    };
    let state = shared.clone();
    let creator = |cc: &eframe::CreationContext<'_>| {
        let (commands, received) = mpsc::channel();
        let (notes, ctx) = (state.clone(), cc.egui_ctx.clone());
        *rt::SINK.lock().unwrap() = Some(Box::new(move |note| {
            notes.lock().unwrap().notes.push(note);
            ctx.request_repaint();
        }));
        let (ended, ctx) = (state.clone(), cc.egui_ctx.clone());
        let session = session.take().expect("the window is created once");
        let thread = std::thread::Builder::new().stack_size(64 << 20);
        thread.spawn(move || {
            // A panic of the session is a bug of vdbg: the window says so and stays, with
            // the waveforms so far, where it would show a run that never ends.
            let run = std::panic::AssertUnwindSafe(|| session(received));
            match std::panic::catch_unwind(run) {
                Ok(code) => ended.lock().unwrap().code = Some(code),
                Err(panic) => {
                    let text = panic.downcast_ref::<String>().map(String::as_str);
                    let text = text.or(panic.downcast_ref::<&str>().copied());
                    let line = format!(
                        "# ** Fatal: internal error of vdbg, the simulation is over: {}",
                        text.unwrap_or("no message")
                    );
                    let mut ended = ended.lock().unwrap();
                    ended.notes.extend([Note::Line(line), Note::Ended]);
                }
            }
            ctx.request_repaint();
        })?;
        // One coherent look in each theme, and the theme chosen the last time.
        cc.egui_ctx.set_visuals_of(egui::Theme::Dark, visuals(true));
        cc.egui_ctx
            .set_visuals_of(egui::Theme::Light, visuals(false));
        cc.egui_ctx.all_styles_mut(|style| {
            style.spacing.item_spacing = egui::vec2(6.0, 5.0);
            style.spacing.button_padding = egui::vec2(7.0, 3.0);
        });
        let saved = theme_file().and_then(|f| std::fs::read_to_string(f).ok());
        let (theme, short, scale) = preferences(saved.as_deref().unwrap_or_default());
        let out = detached(saved.as_deref().unwrap_or_default());
        let theme = match theme {
            "dark" => egui::ThemePreference::Dark,
            "light" => egui::ThemePreference::Light,
            _ => egui::ThemePreference::System,
        };
        cc.egui_ctx.set_theme(theme);
        let app = App {
            shared: state,
            commands,
            lines: vec![],
            input: String::new(),
            history: vec![],
            recall: 0,
            tab: Tab::Shell,
            script: String::new(),
            script_file: String::new(),
            recent: (saved.as_deref().unwrap_or_default().lines())
                .filter_map(|l| l.strip_prefix("script "))
                .map(String::from)
                .collect(),
            store: None,
            traces_read: HashMap::new(),
            values: HashMap::new(),
            values_at: 0,
            looked: std::time::Instant::now(),
            sources: vec![],
            source: None,
            breaks: vec![],
            stopped: None,
            jump: None,
            rows: vec![],
            dividers: vec![],
            folded: HashSet::new(),
            list_from: 0,
            list_lines: 200,
            listing: None,
            visits: None,
            visiting: None,
            visited: mpsc::channel(),
            units: None,
            stale: false,
            stack: vec![],
            locals: vec![],
            memories: vec![],
            chosen: None,
            mem_from: String::new(),
            mem_file: String::new(),
            mem_radix: "hex",
            cells: vec![],
            mem_stale: false,
            mem_wait: false,
            detached: out.iter().map(|(tab, _)| *tab).collect(),
            places: vec![],
            opens: out
                .iter()
                .filter_map(|(tab, at)| Some((*tab, (*at)?)))
                .collect(),
            mem_edit: None,
            var_edit: None,
            reference: None,
            differ: HashMap::new(),
            comparing: HashSet::new(),
            compared: mpsc::channel(),
            find: String::new(),
            expanded: HashSet::new(),
            drag: None,
            wanted: vec![],
            radix: HashMap::new(),
            all: None,
            top: String::new(),
            setup: PathBuf::new(),
            saved: vec![],
            scopes: vec![],
            open: Default::default(),
            scope: 0,
            listed: vec![],
            listed_for: None,
            picked: HashSet::new(),
            pick_from: None,
            filter: String::new(),
            run_for: "100 ns".into(),
            start: 0.0,
            scale: 1e6,
            cursor: 0,
            marker: None,
            range: None,
            selected: None,
            selection: HashSet::new(),
            analog: HashSet::new(),
            blocks: None,
            block_lines: None,
            blocks_asked: None,
            blocks_shown: None,
            enlarged: scale,
            fit: false,
            viewed: (1.0, egui::Vec2::ZERO, egui::Vec2::ZERO),
            flow: false,
            short,
            fill: !saved
                .as_deref()
                .unwrap_or_default()
                .lines()
                .any(|l| l.trim() == "fixed rows"),
            tall: 20.0,
            layout: Layout {
                names: 220.0,
                values: 110.0,
                row: 20.0,
                right: false,
                unit: None,
                snap: 0.0,
            },
            tints: HashMap::new(),
            now: 0,
            busy: true,
            traces: None,
            fitted: false,
            colors: palette(true),
            kept: saved.unwrap_or_default(),
        };
        Ok(Box::new(app) as Box<dyn eframe::App>)
    };
    let done = eframe::run_native("vdbg", options, Box::new(creator));
    *rt::SINK.lock().unwrap() = None;
    // The window is gone, and the commands with it: the session stops its run, saves what
    // it has to and ends. It holds `shared` until then; a minute is for a session that hangs.
    rt::STOP.store(true, Ordering::Relaxed);
    let closed = std::time::Instant::now();
    while Arc::strong_count(&shared) > 1 && closed.elapsed().as_secs() < 60 {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    match done {
        Err(e) if shared.lock().unwrap().code.is_none() && Arc::strong_count(&shared) == 1 => {
            Err(e.to_string())
        }
        _ => Ok(shared.lock().unwrap().code.unwrap_or(0)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wave_layout_options() {
        let mut layout = Layout {
            names: 220.0,
            values: 110.0,
            row: 20.0,
            right: false,
            unit: None,
            snap: 0.0,
        };
        for (option, value) in [
            ("-namecolwidth", "300"),
            ("-rowmargin", "8"),
            ("-justifyvalue", "right"),
            ("-timelineunits", "ns"),
            ("-snapdistance", "10"),
        ] {
            assert!(layout.set(option, value), "{option}");
        }
        assert_eq!(
            (layout.names, layout.row, layout.right),
            (300.0, 24.0, true)
        );
        assert!(!layout.set("-nothing", "1") && !layout.set("-namecolwidth", "wide"));
        // `write format wave` keeps it as a line that sets it again (`-signalnamewidth` is
        // the window's own).
        let text = layout.text(true);
        let words: Vec<&str> = text.split_whitespace().collect();
        assert_eq!(words[..2], ["configure", "wave"]);
        let mut again = Layout {
            names: 1.0,
            values: 1.0,
            row: 1.0,
            right: false,
            unit: None,
            snap: 1.0,
        };
        for pair in words[2..].chunks(2) {
            assert!(
                again.set(pair[0], pair[1]) || pair == ["-signalnamewidth", "1"],
                "{pair:?}"
            );
        }
        let fields = |l: &Layout| (l.names, l.values, l.row, l.right, l.unit, l.snap);
        assert_eq!(fields(&again), fields(&layout));
        // The ruler in nanoseconds, whatever the size of the time.
        assert_eq!(time_in(2_500_000_000, layout.unit), "2500 ns");
        assert_eq!(time_in(2000, layout.unit), "0.002 ns");
        assert_eq!(time_text(2_500_000_000), "2.5 us");
        // A cursor 4 before a change goes to it when 5 is within reach, and stays at 3.
        assert_eq!(snapped(96, [Some(50), Some(100)], 5), 100);
        assert_eq!(snapped(96, [Some(50), Some(100)], 3), 96);
        assert_eq!(snapped(96, [None, None], 5), 96);
        // Four rows of 20 and 30 of dividers in 300: the rows share the 270 that is left.
        assert_eq!(filling(true, 20.0, 20.0, 4.0, 110.0, 300.0), 67.0);
        // Not below the height that was set, nor above six times it, nor when turned off.
        assert_eq!(filling(true, 20.0, 20.0, 40.0, 830.0, 300.0), 20.0);
        assert_eq!(filling(true, 20.0, 20.0, 1.0, 20.0, 300.0), 120.0);
        assert_eq!(filling(false, 20.0, 67.0, 4.0, 298.0, 300.0), 20.0);
    }

    #[test]
    fn names_values_and_times() {
        let seg = |time, value: u8| Seg {
            time,
            value: Some(vec![value]),
            many: false,
        };
        // The same until 10, then apart until ours follows at 25; apart again from 40 on.
        let ours = [seg(0, 2), seg(25, 3), seg(40, 2)];
        let theirs = [seg(0, 2), seg(10, 3)];
        assert_eq!(differences(&ours, &theirs, 50), [(10, 25), (40, 50)]);
        assert_eq!(differences(&ours, &ours, 50), []);
        assert_eq!(
            parts(vec![10, 20, 5, 40, 20], 5, 30),
            [(5, 9), (10, 19), (20, 30)]
        );
        assert_eq!(parts(vec![3], 8, 7), []);

        assert_eq!(level(5.0, (0.0, 10.0), (10.0, 30.0)), 20.0);
        assert_eq!(level(7.0, (7.0, 7.0), (10.0, 30.0)), 20.0);
        let setup = [
            "-divider {Test bench}",
            "-analog -color pink -radix hex /tb/a",
        ]
        .map(String::from);
        assert_eq!(tint("Gold", true), tint("yellow", true));
        assert_eq!(
            tint("#102030", false),
            Some(egui::Color32::from_rgb(16, 32, 48))
        );
        assert_eq!(tint("mauve", true), None);
        assert_eq!(tint("OrangeRed", true), tint("orange", true));
        assert_eq!(setup_paths(&setup_text(&setup)), setup);
        let path = std::env::temp_dir().join(format!("vdbg-gui-test-{}.waves", std::process::id()));
        let sig = |name: &str, len, kind| crate::wave::Sig {
            name: name.into(),
            net: 0,
            off: 0,
            len,
            kind,
            left: len as i64 - 1,
            down: true,
            signed: false,
        };
        let sigs = vec![
            sig("/tb/clk", 1, Kind::Logic),
            sig("/tb/dut/count", 8, Kind::Logic),
            sig("/tb/dut/state", 1, Kind::Enum(0)),
            sig("/tb/dut/r.count", 8, Kind::Int),
            // `sfixed(3 downto -4)`.
            crate::wave::Sig {
                left: 3,
                signed: true,
                ..sig("/tb/dut/gain", 8, Kind::Logic)
            },
        ];
        let enums = vec![vec!["idle".to_string(), "busy".to_string()]];
        let store = Store::create(&path, sigs, enums).unwrap();
        // Long signals, read part by part: a clock that stops early in the other run, and
        // a state that steps at each clock.
        let other = path.with_extension("other");
        let sigs = vec![sig("/tb/clk", 1, Kind::Logic)];
        let theirs = Store::create(&other, sigs, vec![]).unwrap();
        let (mut ours, mut them) = (store.changes(), theirs.changes());
        for i in 0..300_000u64 {
            ours.change(0, i * 5, &[2 + (i % 2) as u8]);
            ours.change(2, i * 5, &[(i % 2) as u8]);
            if !(100_001..200_000).contains(&i) {
                them.change(0, i * 5, &[2 + (i % 2) as u8]);
            }
        }
        drop((ours, them));
        store.sync();
        theirs.sync();
        assert!(store.marks(0).len() > 3, "{:?}", store.marks(0));
        // Their clock stays at 0 from edge 100 000 on: ours differs each time it is 1.
        let found = compare(&store, 0, &theirs, 0, 1_500_000);
        // As when all of both is read at once.
        let all = |store: &Store| store.window(0, 0, 1_500_000, 1);
        assert_eq!(found, differences(&all(&store), &all(&theirs), 1_500_000));
        assert_eq!((found.len(), found[0]), (50_000, (500_005, 500_010)));
        let (counted, reached) = steps(&store, 2, 1_500_000);
        assert_eq!(counted[&(0, 1)] + counted[&(1, 0)], 299_999);
        assert_eq!(reached.len(), 2);
        assert_eq!(shown(&store, 0, &[3], None), "1");
        assert_eq!(shown(&store, 0, &[0], None), "U");
        assert_eq!(shown(&store, 1, &[2, 2, 2, 2, 3, 2, 3, 2], None), "0A");
        assert_eq!(shown(&store, 1, &[2, 2, 2, 2, 1, 2, 3, 2], None), "0X");
        assert_eq!(shown(&store, 2, &[1], None), "busy");
        let ten = [2, 2, 2, 2, 3, 2, 3, 2];
        assert_eq!(shown(&store, 1, &ten, Some("decimal")), "10");
        assert_eq!(shown(&store, 1, &ten, Some("binary")), "00001010");
        // 1111.1010 is -0.375 as an sfixed; read as unsigned it is 15.625.
        let fixed = [3, 3, 3, 3, 3, 2, 3, 2];
        assert_eq!(shown(&store, 4, &fixed, None), "-0.375");
        assert_eq!(shown(&store, 4, &fixed, Some("unsigned")), "15.625");
        assert_eq!(shown(&store, 4, &fixed, Some("binary")), "1111.1010");
        assert_eq!(shown(&store, 4, &fixed, Some("hex")), "FA");
        assert_eq!(find(&store, "dut/count"), [1]);
        assert_eq!(find(&store, "sim:/TB/clk"), [0]);
        assert_eq!(find(&store, "*"), [0]);
        assert_eq!(find(&store, "/tb/dut/*"), [1, 2, 3, 4]);
        assert_eq!(find(&store, "dut/r.count"), [3], "an element of a record");
        assert_eq!(find(&store, "dut/r"), [3], "a record is its elements");
        assert!(find(&store, "dut/sta").is_empty());
        assert_eq!(find(&store, "tb.dut.state"), [2]);
        assert!(find(&store, "nosuch").is_empty());
        let scopes = scopes(&store);
        let tree = scopes
            .iter()
            .map(|s| (s.path.as_str(), s.depth, s.parent, &s.sigs[..]));
        let tree: Vec<_> = tree.collect();
        assert_eq!(
            tree,
            [
                ("/tb", 0, true, &[0][..]),
                ("/tb/dut", 1, false, &[1, 2, 3, 4][..])
            ]
        );
        let setup = ["/tb/clk".to_string(), "/tb/dut/count".to_string()];
        assert_eq!(
            setup_text(&setup),
            "add wave /tb/clk\nadd wave /tb/dut/count\n"
        );
        assert_eq!(setup_paths(&setup_text(&setup)), setup);
        let note = "#    Time: 216 ns  Iteration: 0  Process: /tb/stim File: /src/a b.vhd(62)";
        assert_eq!(source_line(note), Some(("/src/a b.vhd", 62)));
        assert_eq!(source_line("# ** Note: count = 4"), None);
        assert_eq!(preferences("dark\n"), ("dark", false, 1.0));
        assert_eq!(
            preferences("light\nshort\nscale 0.51\n"),
            ("light", true, 0.51)
        );
        assert_eq!(preferences(""), ("", false, 1.0));
        let out = detached("dark\nscale 1.00\nout Waves\nout Source 10 20 900 500\nout Nope\n");
        assert_eq!(
            out,
            [
                (Tab::Waves, None),
                (Tab::Source, Some([10.0, 20.0, 900.0, 500.0]))
            ]
        );
        let driver = "#    Driver /tb/dut/count /src/a b.vhd(14)";
        assert_eq!(source_line(driver), Some(("/src/a b.vhd", 14)));
        assert_eq!(source_line("   Process /tb/always@3"), None);
        assert_eq!(time_text(0), "0 fs");
        assert_eq!(time_text(216_000_000), "216 ns");
        assert_eq!(time_text(7_546_985_000_000), "7.547 ms");
        assert_eq!(time_text(68_457_446), "68.457 ns");
    }
}
