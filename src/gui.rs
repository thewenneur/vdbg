//! The window of `vsim` without `-c`: the signals of the design, their waveforms, and a
//! Tcl shell that runs the same commands and scripts as the command line.
//!
//! The session runs on a thread of its own and knows nothing of the window: it takes
//! command lines from a channel and tells what happens through `rt::note`. The waveforms
//! are read from the VCD file that the kernel writes.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, mpsc};

use eframe::egui;

use crate::rt::{self, Note};

/// One signal of the waveform file.
struct Var {
    path: String,
    bits: usize,
    /// The time and the value of each change, in VCD's letters.
    changes: Vec<(u64, String)>,
}

impl Var {
    fn at(&self, time: u64) -> &str {
        let after = self.changes.partition_point(|c| c.0 <= time);
        after.checked_sub(1).map_or("", |i| &self.changes[i].1)
    }
}

/// A value as shown: one bit as it is, more bits in hexadecimal when all are known.
fn shown(value: &str, bits: usize) -> String {
    if bits == 1 || value.is_empty() || value.contains(|c| c != '0' && c != '1') {
        return value.to_string();
    }
    let padded = format!("{value:0>width$}", width = value.len().div_ceil(4) * 4);
    let digits = padded.as_bytes().chunks(4).map(|nibble| {
        let n = nibble.iter().fold(0, |n, b| n * 2 + (b - b'0') as u32);
        char::from_digit(n, 16).unwrap().to_ascii_uppercase()
    });
    digits.collect()
}

/// A time in the unit that reads best: `7.5 ms`, `216 ns`.
fn time_text(fs: u64) -> String {
    let units = ["fs", "ps", "ns", "us", "ms", "s"];
    let unit = (fs.max(1).ilog10() / 3).min(5) as usize;
    let value = format!("{:.3}", fs as f64 / 1000f64.powi(unit as i32));
    let value = value.trim_end_matches('0').trim_end_matches('.');
    format!("{value} {}", units[unit])
}

/// What was read of a VCD file so far.
/// shortcut: every change of every signal, in memory; read the visible part of an indexed
/// format when designs get too big for that.
#[derive(Default)]
pub struct Waves {
    vars: Vec<Var>,
    ids: HashMap<String, usize>,
    scope: Vec<String>,
    /// The time of the last `#` line, in fs.
    now: u64,
    /// How much of the file was read, and its end when that was not a whole line.
    offset: u64,
    rest: String,
}

impl Waves {
    /// Reads what the file has gained.
    fn read(&mut self, path: &Path) {
        let Ok(mut file) = std::fs::File::open(path) else {
            return;
        };
        let mut bytes = vec![];
        if file.seek(SeekFrom::Start(self.offset)).is_err() || file.read_to_end(&mut bytes).is_err()
        {
            return;
        }
        self.offset += bytes.len() as u64;
        let text = std::mem::take(&mut self.rest) + &String::from_utf8_lossy(&bytes);
        let whole = text.rfind('\n').map_or(0, |i| i + 1);
        text[..whole].lines().for_each(|line| self.line(line));
        self.rest = text[whole..].to_string();
    }

    fn line(&mut self, line: &str) {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["$scope", _, name, ..] => self.scope.push(name.to_string()),
            ["$upscope", ..] => _ = self.scope.pop(),
            ["$var", _, bits, id, name, ..] => {
                self.ids.insert(id.to_string(), self.vars.len());
                self.vars.push(Var {
                    path: format!("/{}/{name}", self.scope.join("/")),
                    bits: bits.parse().unwrap_or(1),
                    changes: vec![],
                });
            }
            [time] if time.starts_with('#') => self.now = time[1..].parse().unwrap_or(self.now),
            [value, id] if value.starts_with('b') => self.change(id, &value[1..]),
            [change] if change.is_ascii() && !change.starts_with('$') => {
                let (value, id) = change.split_at(1);
                self.change(id, value);
            }
            _ => {}
        }
    }

    fn change(&mut self, id: &str, value: &str) {
        if let Some(&var) = self.ids.get(id) {
            self.vars[var].changes.push((self.now, value.to_string()));
        }
    }

    /// The signals that `add wave` names: a path from the root or from the top, any case,
    /// with `*` for all the signals of a scope.
    fn find(&self, name: &str) -> Vec<usize> {
        let name = name.strip_prefix("sim:").unwrap_or(name).replace('.', "/");
        let top = self
            .vars
            .first()
            .map_or("", |v| v.path.split('/').nth(1).unwrap_or(""));
        let wanted = [
            format!("/{}", name.trim_start_matches('/')),
            format!("/{top}/{}", name.trim_start_matches('/')),
        ];
        let is = |path: &str, wanted: &str| match wanted.strip_suffix('*') {
            Some(scope) => {
                let leaf = path.get(scope.len()..).filter(|_| {
                    path.get(..scope.len())
                        .is_some_and(|p| p.eq_ignore_ascii_case(scope))
                });
                leaf.is_some_and(|leaf| !leaf.contains('/'))
            }
            None => path.eq_ignore_ascii_case(wanted),
        };
        let found = |wanted: &String| -> Vec<usize> {
            let vars = self.vars.iter().enumerate();
            vars.filter(|(_, v)| is(&v.path, wanted))
                .map(|(i, _)| i)
                .collect()
        };
        wanted
            .iter()
            .map(found)
            .find(|f| !f.is_empty())
            .unwrap_or_default()
    }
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

/// What the session thread leaves for the window.
#[derive(Default)]
struct Shared {
    notes: Vec<Note>,
    /// The session ended with this code.
    code: Option<u8>,
}

#[derive(PartialEq)]
enum Tab {
    Shell,
    Script,
    Source,
}

struct App {
    shared: Arc<Mutex<Shared>>,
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
    waves: Waves,
    file: Option<PathBuf>,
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
    wanted: Vec<String>,
    /// The top of the design, the file that keeps its wave setup between sessions, and the
    /// signals that the file holds.
    top: String,
    setup: PathBuf,
    saved: Vec<String>,
    /// The scopes and their signals, for the list.
    scopes: Vec<(String, Vec<usize>)>,
    filter: String,
    run_for: String,
    /// The time at the left of the wave view, in fs, and how many fs a point is.
    start: f64,
    scale: f64,
    cursor: u64,
    now: u64,
    busy: bool,
    /// The width of the traces, once they were shown.
    traces: Option<f32>,
    /// The first run was shown whole.
    fitted: bool,
}

/// A widget at the left of a cell of the wave view.
fn cell(ui: &mut egui::Ui, width: f32, widget: impl egui::Widget) -> egui::Response {
    let layout = egui::Layout::left_to_right(egui::Align::Center);
    ui.allocate_ui_with_layout(egui::vec2(width, ROW), layout, |ui| {
        ui.set_min_size(egui::vec2(width, ROW));
        ui.add(widget)
    })
    .inner
}

const ROW: f32 = 20.0;
const NAMES: f32 = 220.0;
const VALUES: f32 = 110.0;

impl App {
    fn send(&mut self, command: &str) {
        if command.trim().is_empty() {
            return;
        }
        self.lines
            .extend(command.lines().map(|l| format!("VSIM> {l}")));
        // Where the run stopped holds until the next command.
        (self.busy, self.stopped) = (true, None);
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
                Note::Break(at) => {
                    if let Some((file, line)) = at.rsplit_once('(') {
                        self.open(file);
                        self.jump = line.trim_end_matches(')').parse().ok();
                        self.tab = Tab::Source;
                    }
                    self.stopped = Some(at);
                }
                Note::Breaks(breaks) => self.breaks = breaks,
                Note::Loaded(file, sources) => {
                    (self.sources, self.source, self.breaks) = (sources, None, vec![]);
                    let shown = self.row_paths();
                    self.waves = Waves::default();
                    self.waves.read(&file);
                    self.file = Some(file);
                    (self.rows, self.scopes) = (vec![], vec![]);
                    let top = self.waves.vars.first();
                    let top = top.map_or("", |v| v.path.split('/').nth(1).unwrap_or(""));
                    // The same design again keeps its signals and the view; another one
                    // gets the signals it had in the last session.
                    if top != self.top {
                        self.top = top.to_string();
                        self.setup = std::env::current_dir().unwrap_or_default();
                        self.setup.push(format!(".vdbg/{top}.wave.do"));
                        let text = std::fs::read_to_string(&self.setup).unwrap_or_default();
                        self.saved = setup_paths(&text);
                        self.wanted.splice(0..0, self.saved.clone());
                        (self.start, self.scale, self.fitted, self.cursor) = (0.0, 1e6, false, 0);
                    } else {
                        self.wanted.splice(0..0, shown);
                    }
                }
                Note::Idle(now) => {
                    (self.busy, self.now) = (false, now);
                    if let Some(file) = &self.file {
                        self.waves.read(file);
                    }
                    // The first run is shown whole.
                    if !self.fitted && self.end() > 0 {
                        self.fitted = true;
                        self.fit(ctx);
                    }
                }
            }
        }
        for name in std::mem::take(&mut self.wanted) {
            match self.waves.find(&name) {
                found if found.is_empty() && self.busy => self.wanted.push(name),
                found if found.is_empty() => {
                    self.lines
                        .push(format!("# ** Error: add wave: no signal `{name}`"));
                }
                found => {
                    let new: Vec<usize> = found
                        .into_iter()
                        .filter(|v| !self.rows.contains(v))
                        .collect();
                    self.rows.extend(new);
                }
            }
        }
        if self.scopes.is_empty() && !self.waves.vars.is_empty() {
            let mut scopes: Vec<(String, Vec<usize>)> = vec![];
            for (i, var) in self.waves.vars.iter().enumerate() {
                let scope = var.path.rsplit_once('/').map_or("", |(scope, _)| scope);
                match scopes.iter_mut().find(|(s, _)| s == scope) {
                    Some((_, vars)) => vars.push(i),
                    None => scopes.push((scope.to_string(), vec![i])),
                }
            }
            self.scopes = scopes;
        }
        if code.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn row_paths(&self) -> Vec<String> {
        let rows = self.rows.iter();
        rows.map(|&v| self.waves.vars[v].path.clone()).collect()
    }

    /// Writes the wave setup when it changed, for the next session.
    fn save_setup(&mut self) {
        let rows = self.rows.iter().map(|&v| &self.waves.vars[v].path);
        // Not while signals are still looked for, which is a setup half restored.
        if self.busy || !self.wanted.is_empty() || rows.eq(&self.saved) {
            return;
        }
        self.saved = self.row_paths();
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
                        .color(egui::Color32::RED);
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
                        text.background_color(egui::Color32::DARK_BLUE)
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
        ui.horizontal(|ui| {
            if ui.button("Run").on_hover_text("run <time>").clicked() {
                self.send(&format!("run {}", self.run_for));
            }
            ui.add(egui::TextEdit::singleline(&mut self.run_for).desired_width(70.0));
            if ui.button("Run all").on_hover_text("run -all").clicked() {
                self.send("run -all");
            }
            if ui
                .button("Continue")
                .on_hover_text("run -continue")
                .clicked()
            {
                self.send("run -continue");
            }
            if ui.button("Step").on_hover_text("step").clicked() {
                self.send("step");
            }
            if ui.button("Step over").on_hover_text("step -over").clicked() {
                self.send("step -over");
            }
            if ui.button("Break").on_hover_text("Stops the run").clicked() {
                rt::STOP.store(true, Ordering::Relaxed);
            }
            ui.separator();
            if ui.button("Zoom in").clicked() {
                self.scale /= 2.0;
            }
            if ui.button("Zoom out").clicked() {
                self.scale *= 2.0;
            }
            if ui.button("Zoom full").clicked() {
                self.fit(ui.ctx());
            }
            ui.separator();
            ui.label(format!("Now: {}", time_text(self.now)));
            ui.label(format!("Cursor: {}", time_text(self.cursor)));
            if self.busy {
                ui.spinner();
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

    /// The end of what there is to show.
    fn end(&self) -> u64 {
        self.now.max(self.waves.now)
    }

    fn objects(&mut self, ui: &mut egui::Ui) {
        ui.heading("Objects");
        ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("Filter"));
        let filter = self.filter.to_lowercase();
        let mut add = vec![];
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                for (n, (scope, vars)) in self.scopes.iter().enumerate() {
                    let matching: Vec<usize> = (vars.iter().copied())
                        .filter(|&v| self.waves.vars[v].path.to_lowercase().contains(&filter))
                        .collect();
                    if matching.is_empty() {
                        continue;
                    }
                    let header = egui::CollapsingHeader::new(scope)
                        .id_salt(n)
                        .default_open(n == 0 || !filter.is_empty());
                    header.show(ui, |ui| {
                        for v in matching {
                            let var = &self.waves.vars[v];
                            let leaf = var.path.rsplit('/').next().unwrap_or_default();
                            let value = shown(var.at(self.cursor), var.bits);
                            let label = ui.selectable_label(false, format!("{leaf}  {value}"));
                            if label
                                .on_hover_text("Double click to add to the waves")
                                .double_clicked()
                            {
                                add.push(v);
                            }
                        }
                    });
                }
            });
        add.retain(|v| !self.rows.contains(v));
        self.rows.extend(add);
    }

    fn shell(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.tab, Tab::Shell, "Tcl shell");
            ui.selectable_value(&mut self.tab, Tab::Script, "Script");
            ui.selectable_value(&mut self.tab, Tab::Source, "Source");
        });
        ui.separator();
        if self.tab == Tab::Source {
            return self.source_view(ui);
        }
        if self.tab == Tab::Script {
            ui.horizontal(|ui| {
                if ui.button("Run the script").clicked() {
                    let script = self.script.clone();
                    self.send(&script);
                    self.tab = Tab::Shell;
                }
                ui.separator();
                ui.label("File:");
                ui.add(egui::TextEdit::singleline(&mut self.script_file).desired_width(300.0));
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
                    self.send(&format!("do {{{}}}", self.script_file));
                    self.tab = Tab::Shell;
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
        transcript.show_rows(ui, row, self.lines.len(), |ui, rows| {
            for line in &self.lines[rows] {
                ui.monospace(line);
            }
        });
    }

    fn wave_view(&mut self, ui: &mut egui::Ui) {
        let mut remove = None;
        ui.horizontal(|ui| {
            cell(ui, NAMES, egui::Label::new("Signal"));
            cell(ui, VALUES, egui::Label::new("Value"));
            let size = egui::vec2(ui.available_width(), ROW);
            let (ruler, painter) = ui.allocate_painter(size, egui::Sense::click_and_drag());
            self.traces = Some(ruler.rect.width());
            self.ruler(&painter, ruler.rect);
            self.pointer(ui, &ruler);
        });
        ui.separator();
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                for (n, &v) in self.rows.clone().iter().enumerate() {
                    ui.horizontal(|ui| {
                        let var = &self.waves.vars[v];
                        let name = egui::Label::new(&var.path)
                            .truncate()
                            .sense(egui::Sense::click());
                        let name = cell(ui, NAMES, name).on_hover_text(&var.path);
                        name.context_menu(|ui| {
                            if ui.button("Remove").clicked() {
                                remove = Some(n);
                            }
                        });
                        let value = shown(var.at(self.cursor), var.bits);
                        cell(ui, VALUES, egui::Label::new(value).truncate());
                        let size = egui::vec2(ui.available_width(), ROW);
                        let (trace, painter) =
                            ui.allocate_painter(size, egui::Sense::click_and_drag());
                        self.trace(&painter, trace.rect, &self.waves.vars[v]);
                        self.pointer(ui, &trace);
                    });
                }
                if self.rows.is_empty() {
                    ui.label("No signal yet: double click one in Objects, or `add wave <signal>`.");
                }
            });
        if let Some(n) = remove {
            self.rows.remove(n);
        }
    }

    /// A click sets the cursor; the wheel moves in time, and zooms with Ctrl.
    fn pointer(&mut self, ui: &egui::Ui, area: &egui::Response) {
        let time = |x: f32, app: &Self| app.start + (x - area.rect.left()) as f64 * app.scale;
        if let Some(at) = area.interact_pointer_pos() {
            self.cursor = time(at.x, self).max(0.0) as u64;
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

    fn ruler(&self, painter: &egui::Painter, rect: egui::Rect) {
        // A tick every 1, 2 or 5 times a power of ten, at least 90 points apart.
        let least = 90.0 * self.scale;
        let power = 10f64.powf(least.log10().floor());
        let step = [1.0, 2.0, 5.0, 10.0].map(|m| m * power);
        let step = step
            .into_iter()
            .find(|s| *s >= least)
            .unwrap_or(power * 10.0)
            .max(1.0);
        let color = painter.ctx().global_style().visuals.weak_text_color();
        let mut time = (self.start / step).ceil() * step;
        while self.x(rect, time as u64) < rect.right() {
            let x = self.x(rect, time as u64);
            painter.vline(x, rect.bottom() - 5.0..=rect.bottom(), (1.0, color));
            let at = egui::pos2(x + 3.0, rect.top());
            let font = egui::FontId::monospace(11.0);
            painter.text(
                at,
                egui::Align2::LEFT_TOP,
                time_text(time as u64),
                font,
                color,
            );
            time += step;
        }
        self.cursor_line(painter, rect);
    }

    fn cursor_line(&self, painter: &egui::Painter, rect: egui::Rect) {
        let x = self.x(rect, self.cursor);
        if rect.x_range().contains(x) {
            painter.vline(x, rect.y_range(), (1.0, egui::Color32::YELLOW));
        }
    }

    fn trace(&self, painter: &egui::Painter, rect: egui::Rect, var: &Var) {
        let (green, red, blue) = (
            egui::Color32::from_rgb(90, 220, 110),
            egui::Color32::from_rgb(230, 80, 80),
            egui::Color32::from_rgb(90, 150, 240),
        );
        let (top, bottom) = (rect.top() + 3.0, rect.bottom() - 3.0);
        let end = self.x(rect, self.end()).min(rect.right());
        let first = self.start.max(0.0) as u64;
        let mut i = var
            .changes
            .partition_point(|c| c.0 <= first)
            .saturating_sub(1);
        while let Some((time, _)) = var.changes.get(i) {
            let from = self.x(rect, *time).max(rect.left());
            if from >= rect.right() {
                break;
            }
            // The changes that fall on the same point are one line: the last one shows.
            let next_point = self.start + (from - rect.left() + 1.0) as f64 * self.scale;
            let within = var.changes.partition_point(|c| (c.0 as f64) < next_point);
            let crowded = within > i + 1;
            i = i.max(within.saturating_sub(1));
            let value = var.changes[i].1.as_str();
            let to = var
                .changes
                .get(i + 1)
                .map_or(end, |c| self.x(rect, c.0).min(rect.right()));
            let known = !value.contains(|c| c != '0' && c != '1');
            let color = match value {
                _ if known => green,
                v if v.chars().all(|c| c == 'z') => blue,
                _ => red,
            };
            if crowded || *time > first {
                painter.vline(from, top..=bottom, (1.0, color));
            }
            if var.bits == 1 {
                let y = match value {
                    "1" => top,
                    "0" => bottom,
                    _ => (top + bottom) / 2.0,
                };
                painter.hline(from..=to, y, (1.5, color));
            } else {
                painter.hline(from..=to, top, (1.0, color));
                painter.hline(from..=to, bottom, (1.0, color));
                if to - from > 14.0 {
                    let clip =
                        egui::Rect::from_min_max(egui::pos2(from, top), egui::pos2(to, bottom));
                    let at = egui::pos2(from + 4.0, rect.center().y);
                    let font = egui::FontId::monospace(11.0);
                    let text = shown(value, var.bits);
                    let white = egui::Color32::from_gray(230);
                    (painter.with_clip_rect(clip)).text(
                        at,
                        egui::Align2::LEFT_CENTER,
                        text,
                        font,
                        white,
                    );
                }
            }
            i += 1;
        }
        self.cursor_line(painter, rect);
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.take_notes(ui.ctx());
        egui::Panel::top("toolbar").show(ui, |ui| self.toolbar(ui));
        let shell = egui::Panel::bottom("shell")
            .resizable(true)
            .default_size(260.0);
        shell.show(ui, |ui| self.shell(ui));
        let objects = egui::Panel::left("objects")
            .resizable(true)
            .default_size(260.0);
        objects.show(ui, |ui| self.objects(ui));
        egui::CentralPanel::default().show(ui, |ui| self.wave_view(ui));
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
            let code = session(received);
            ended.lock().unwrap().code = Some(code);
            ctx.request_repaint();
        })?;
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
            waves: Waves::default(),
            file: None,
            sources: vec![],
            source: None,
            breaks: vec![],
            stopped: None,
            jump: None,
            rows: vec![],
            wanted: vec![],
            top: String::new(),
            setup: PathBuf::new(),
            saved: vec![],
            scopes: vec![],
            filter: String::new(),
            run_for: "100 ns".into(),
            start: 0.0,
            scale: 1e6,
            cursor: 0,
            now: 0,
            busy: true,
            traces: None,
            fitted: false,
        };
        Ok(Box::new(app) as Box<dyn eframe::App>)
    };
    let done = eframe::run_native("vdbg", options, Box::new(creator));
    *rt::SINK.lock().unwrap() = None;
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
    fn vcd_is_read_in_pieces() {
        let path = std::env::temp_dir().join(format!("vdbg-gui-test-{}.vcd", std::process::id()));
        let head = "$timescale 1 fs $end\n$scope module tb $end\n$var wire 1 p0 clk $end\n\
            $scope module dut $end\n$var wire 8 p1 count $end\n$upscope $end\n$upscope $end\n\
            $enddefinitions $end\n#0\n0p0\nbxxxxxxxx p1\n#5000000\n1p";
        std::fs::write(&path, head).unwrap();
        let mut waves = Waves::default();
        waves.read(&path);
        assert_eq!(waves.vars[1].path, "/tb/dut/count");
        assert_eq!(
            waves.vars[0].changes.len(),
            1,
            "`1p` is not a whole line yet"
        );
        std::fs::write(&path, format!("{head}0\nb00001010 p1\n")).unwrap();
        waves.read(&path);
        assert_eq!(waves.vars[0].at(5_000_000), "1");
        assert_eq!(waves.vars[0].at(4_999_999), "0");
        assert_eq!(shown(waves.vars[1].at(waves.now), 8), "0A");
        assert_eq!(shown(waves.vars[1].at(0), 8), "xxxxxxxx");
        assert_eq!(waves.find("dut/count"), [1]);
        assert_eq!(waves.find("sim:/TB/clk"), [0]);
        assert_eq!(waves.find("*"), [0]);
        assert_eq!(waves.find("/tb/dut/*"), [1]);
        assert!(waves.find("nosuch").is_empty());
        let setup = ["/tb/clk".to_string(), "/tb/dut/count".to_string()];
        assert_eq!(
            setup_text(&setup),
            "add wave /tb/clk\nadd wave /tb/dut/count\n"
        );
        assert_eq!(setup_paths(&setup_text(&setup)), setup);
        assert_eq!(time_text(0), "0 fs");
        assert_eq!(time_text(216_000_000), "216 ns");
        assert_eq!(time_text(7_546_985_000_000), "7.547 ms");
        assert_eq!(time_text(68_457_446), "68.457 ns");
        let _ = std::fs::remove_file(path);
    }
}
