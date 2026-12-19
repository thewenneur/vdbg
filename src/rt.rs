//! Simulation kernel: nets, drivers, the event queue, and the helpers that
//! compiled code calls. Values are bytes: one per enumeration element
//! (std_logic is its position in "UX01ZWLH-"), eight per integer or time.

use num_bigint::BigInt;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap, VecDeque};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, mpsc};

pub const NONE: u32 = u32::MAX;
pub const FS_PER_NS: u64 = 1_000_000;

/// How a net is written to a waveform file.
#[derive(Clone, PartialEq)]
pub enum Kind {
    /// 8 bytes: an `f64`.
    Real,
    Logic,
    Int,
    /// Enumeration literals, by position.
    Enum(u32),
}

/// A named part of a net that is written to the waveform file: a signal, a
/// port, or one element of a record or of a small array.
#[derive(Clone)]
pub struct Probe {
    pub name: String,
    pub net: u32,
    pub off: usize,
    pub len: usize,
    pub kind: Kind,
    /// The index of the first element of a vector, and whether its range goes `downto`.
    pub left: i64,
    pub down: bool,
    /// A vector that is read as a signed number: the window picks its radix by it.
    #[allow(dead_code)]
    pub signed: bool,
}

/// A variable of a process, or of a subprogram expanded in it: its bytes are at `addr`,
/// encoded as those of a net.
#[derive(Clone)]
pub struct Var {
    pub proc: u32,
    /// Empty for the variables of the process, else the subprogram they are local to.
    pub scope: String,
    pub name: String,
    pub addr: usize,
    pub len: usize,
    pub kind: Kind,
    // The bounds are for the window, which numbers the bits of a vector.
    #[allow(dead_code)]
    pub left: i64,
    #[allow(dead_code)]
    pub down: bool,
}

/// An array too large for one probe per element (a memory): `count` elements of `elem`
/// bytes from `off` of `net`, the first at index `left`.
#[derive(Clone)]
pub struct Array {
    pub name: String,
    pub net: u32,
    pub off: usize,
    pub elem: usize,
    pub count: usize,
    pub left: i64,
    pub down: bool,
    pub kind: Kind,
}

/// In a chain of calls: the body of a subprogram compiled apart, whose caller only the
/// running code knows.
pub const APART: u32 = u32::MAX;

pub struct Net {
    /// The probes on this net.
    pub probes: Vec<u32>,
    pub cur: *mut u8,
    pub prev: *mut u8,
    pub len: usize,
    /// The cycle of the last event.
    pub stamp: u64,
    pub drivers: Vec<u32>,
    pub waits: Vec<u32>,
    pub resolved: bool,
    /// A guarded signal: 1 for `bus`, 2 for `register`; its drivers can be disconnected.
    pub kind: u8,
    /// Of a record: the bytes that are std_ulogic elements, resolved though the net is not.
    pub logic: Vec<bool>,
    /// The elements that a resolution function of the design computes from their drivers.
    pub user: Vec<Resolve>,
    dirty: bool,
    /// A `when` reads this net: `run` pauses at the end of a cycle that changed it.
    watch: bool,
    /// What `force` holds: the offset and the bytes of each part that is forced.
    forced: Vec<(usize, Vec<u8>)>,
    /// The bytes that the current batch of transactions touches.
    touched: (usize, usize),
    /// The bytes where `prev` still differs from `cur` since the last event.
    stale: (usize, usize),
    /// When several drivers share the net, or one drives a part only: the bytes each one
    /// drives, by their start, and the longest of these spans.
    cover: Vec<(usize, usize, u32)>,
    widest: usize,
    /// The parts whose history is kept.
    tracks: Vec<u32>,
}

/// A part of a net whose history is kept, for the attributes of a signal: 'last_value,
/// 'last_event, 'stable, 'active, 'quiet, and the signals 'delayed and 'transaction.
pub struct Track {
    net: u32,
    off: usize,
    len: usize,
    last_value: Vec<u8>,
    /// The time and the cycle of the last event, and of the last transaction.
    event: (u64, u64),
    active: (u64, u64),
    /// S'delayed(t): the driver that gives the value of this part, `t` later.
    follow: Option<(u32, u64)>,
    /// S'transaction: the driver of a bit that each transaction inverts.
    toggle: Option<u32>,
    /// S'stable(t) or, when the flag is set, S'quiet(t): the driver of a boolean that an
    /// event (a transaction) makes false, and that is true again `t` after the last one.
    calm: Option<(u32, u64, bool)>,
}

/// A scalar element of a net and the compiled resolution function of its subtype: the
/// function reads `[count][address of the values]` at `buf` and writes its result after.
pub struct Resolve {
    pub off: usize,
    pub size: usize,
    pub buf: usize,
    pub f: usize,
}

pub struct Driver {
    pub net: u32,
    /// The value over the bytes `base..base + val.len()` of the net: those between the first
    /// and the last that the driver drives. A net of a thousand elements with a driver for
    /// each then costs a thousand elements, not a million.
    val: Vec<u8>,
    base: usize,
    /// The bytes of the net this driver drives.
    spans: Vec<(usize, usize)>,
    /// The value after the transactions of the current batch; `val` takes it over the bytes they name.
    next: Vec<u8>,
    /// Whether the driver drives every byte of the net.
    full: bool,
    /// Disconnected by a `null` transaction, until the next value: the net is resolved
    /// without it.
    quiet: bool,
    pending: VecDeque<(u64, u32, Vec<u8>)>,
    /// The processes that assign through this driver, with the bytes each one drives.
    owners: Vec<(u32, usize, usize)>,
}

pub struct Proc {
    pub func: usize,
    pub path: String,
    /// Where the process is written, `file(line)`; empty when not known.
    pub place: String,
    state: i64,
    waiting: u32,
    /// Bumped by each wait, so that an older timeout is ignored.
    token: u64,
    timed_out: bool,
    queued: bool,
    /// A continuous assignment of Verilog: it runs before the other processes woken with it,
    /// so that they read the nets as they are now.
    pub first: bool,
}

/// A memory of Verilog and the file `$readmemh` or `$readmemb` fills it from: words of `w`
/// bytes from `off` of the net of `drv`, declared `[bounds.0:bounds.1]`.
pub struct Mem {
    pub drv: u32,
    pub off: u32,
    pub w: u32,
    pub bounds: (i64, i64),
    pub file: String,
    pub hex: bool,
}

pub struct Wait {
    pub proc: u32,
    /// `(net, byte offset, byte length)`.
    pub sens: Vec<(u32, u32, u32)>,
    /// Entries of `sens` that wake the process on one edge only: net, offset, whether rising.
    pub edges: Vec<(u32, u32, bool)>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Ev {
    Drv(u32),
    Proc(u32, u64),
    /// A step of a `force`: the force, and which of its values.
    Force(u32, u32),
}

/// A `force` of the user on part of a net: its values in turn, again every `period` if not 0.
struct Force {
    net: u32,
    off: usize,
    /// An empty value ends the force.
    values: Vec<Vec<u8>>,
    period: u64,
    /// `-deposit`: until the next transaction of a driver.
    deposit: bool,
    live: bool,
}

/// A port that is a source of its actual: the bytes `off..` of `net` that it is, its
/// default value, and the processes of its instance (`procs.0..procs.1`). The drivers of
/// these processes start from the default value of the port, not from the value the
/// actual was declared with; a port that none of them drives holds its default value.
pub struct PortInit {
    pub net: u32,
    pub off: usize,
    pub default: Vec<u8>,
    pub procs: (u32, u32),
}

#[derive(Default)]
pub struct Kernel {
    /// Buffers `settle` keeps between calls, not to allocate on each: the new value of the
    /// bytes, and the driver that gives each.
    scratch: (Vec<u8>, Vec<u32>),
    pub now: u64,
    cycle: u64,
    delta: u32,
    initialized: bool,
    started: bool,
    pub nets: Vec<Net>,
    pub probes: Vec<Probe>,
    pub drivers: Vec<Driver>,
    pub procs: Vec<Proc>,
    pub waits: Vec<Wait>,
    /// Functions that compute initial values, run once before the processes.
    pub inits: Vec<usize>,
    /// The ports of mode out, inout or buffer, where each one meets its actual.
    pub port_inits: Vec<PortInit>,
    /// While the design is compiled: the process whose code is being made, or `NONE`.
    pub compiling: Option<u32>,
    /// Implicit signals that follow an expression (GUARD): the function that computes
    /// one, also among `inits`, and the nets it reads. It runs in the cycle where one of
    /// them changes, before the processes.
    pub implied: Vec<(usize, Vec<u32>)>,
    tracks: Vec<Track>,
    pub enums: Vec<Vec<String>>,
    pub locs: Vec<String>,
    /// Transactions for the next delta cycle: driver, offset, length. The bytes are in the driver's `next`.
    delta_q: Vec<(u32, u32, u32)>,
    /// Nets that an update changed: a buffer kept between cycles.
    dirty: Vec<usize>,
    timed: BinaryHeap<Reverse<(u64, u64, Ev)>>,
    forces: Vec<Force>,
    /// A watched net changed in this cycle.
    hit: bool,
    /// The compiled code stops at breakpoints: `armed` is read before each statement.
    pub debug: bool,
    /// Where `run` stops; `run` at a breakpoint moves it.
    pub until: Option<u64>,
    /// The statements with a breakpoint, by location.
    breaks: Vec<bool>,
    /// `step`: the next statement stops.
    step: bool,
    /// `step -over`: the process of the last stop. The next stop is not deeper in its calls.
    over: Option<u32>,
    /// The process of the last stop, and where it counts its calls (0: it does not).
    stopped: (u32, i64),
    /// The statement of the last stop, and its chain of expanded calls.
    stopped_at: (u32, u32),
    /// The variables of the processes, for `examine` and the window.
    pub vars: Vec<Var>,
    /// The arrays that are not split into probes.
    pub arrays: Vec<Array>,
    /// For each place a run can stop at: the subprograms expanded around it, innermost
    /// first, each with the statement that called it (`APART` for one compiled apart).
    pub chains: Vec<Vec<(String, u32)>>,
    /// The calls of subprograms compiled apart that are under way: the statement of the
    /// call and its chain.
    calls: Vec<(u32, u32)>,
    /// One byte that compiled code reads before each statement: not 0 when a breakpoint
    /// is set or `step` is on.
    armed: Option<*mut u8>,
    /// While `run` is on a thread of its own: where a breakpoint tells that it stopped,
    /// and where it waits to go on.
    pub gate: Option<(mpsc::Sender<Stop>, mpsc::Receiver<()>)>,
    seq: u64,
    runnable: Vec<u32>,
    cur_proc: u32,
    pub finished: bool,
    /// Verilog's time unit and precision (`timescale), in fs.
    pub vl_scale: (u64, u64),
    /// Processes that start after the others, lowest rank first: in Verilog, the initial
    /// values of variables, then the `initial` blocks, once every `always` waits.
    pub late: std::collections::HashMap<u32, u8>,
    /// The memories that `$readmemh` and `$readmemb` fill.
    pub mems: Vec<Mem>,
    /// The processes to run once more when nothing else is left to do at the current time.
    pub postponed: Vec<u32>,
    /// The files that `$fopen` opened, by what it gave: null once closed.
    pub vl_files: Vec<(i64, Option<std::fs::File>)>,
    /// Assertions of severity error or failure.
    pub errors: u32,
    msg: String,
    /// What `$write` has printed of a line that is not ended yet.
    line: std::cell::RefCell<String>,
    /// The seed of `$random`.
    seed: i32,
    vcd: Option<std::io::BufWriter<std::fs::File>>,
    vcd_time: u64,
    /// The store that the window shows.
    pub waves: Option<std::sync::Arc<crate::wave::Store>>,
    /// `vsim -wlf <file>`: where a fatal error saves the waveforms before it ends the process.
    pub wlf: Option<std::path::PathBuf>,
    arena: Vec<Box<[u8]>>,
    /// The parts of the arena, as index ranges, that hold objects of packages made when first
    /// used: see `set_frame`.
    pub lasting: Vec<(usize, usize)>,
    /// What `rt_tmp` gave since the last `rt_tmp_free`.
    tmp: Vec<Box<[u8]>>,
    /// For each subprogram compiled apart: the memory of one call (parameters, variables).
    frames: Vec<Vec<(usize, usize)>>,
    /// The frames of the calls under way, saved while a deeper call uses the same memory.
    saved: Vec<u8>,
    /// Where the machine stack was at the first call under way.
    stack_base: usize,
    /// How much of the last of them is in use: they are filled one after the other.
    tmp_used: usize,
    /// Open text files; a file object holds its index plus one, 0 when closed, -1 for `output`.
    files: Vec<Option<TextFile>>,
    /// Whether the last textio `read` found a value.
    read_ok: bool,
}

enum TextFile {
    Read(std::io::BufReader<std::fs::File>),
    Write(std::fs::File),
}

/// What the session tells a window, when there is one.
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub enum Note {
    /// A line of the transcript.
    Line(String),
    /// `add wave <signal>`.
    Wave(String),
    /// A design was loaded: its waveforms and its source files.
    Loaded(std::sync::Arc<crate::wave::Store>, Vec<String>),
    /// The run stopped at a statement: `file(line)`.
    Break(String),
    /// The breakpoints, each as `file(line)`.
    Breaks(Vec<String>),
    /// The last command is done: the time of the simulation.
    Idle(u64),
    /// A command runs, until the next `Idle`.
    Busy,
    /// The run stopped at a statement: the calls that lead there, innermost first, and
    /// the variables of that process, each with its value.
    Stopped(Vec<String>, Vec<[String; 4]>),
    /// The memories of the design that was loaded.
    Memories(Vec<String>),
    /// Elements of a memory, each with its index, after `mem display`.
    Memory(String, Vec<[String; 2]>),
    /// A scope of the design as diagrams: its instances as blocks, and its data flow; then
    /// the file of the scope with the line of each process and assignment, by its title.
    Blocks(
        String,
        [Option<std::sync::Arc<vfl_doc::block::Diagram>>; 2],
        Option<(String, Vec<(String, u32)>)>,
    ),
    /// The design units of the libraries: library, kind, name.
    Units(Vec<[String; 3]>),
    /// The session is over without its window: no command runs any more.
    Ended,
}

type Sink = Box<dyn Fn(Note) + Send>;

/// Where notes go; without it, the transcript goes to the standard output.
pub static SINK: Mutex<Option<Sink>> = Mutex::new(None);

/// The window asks the run to stop.
pub static STOP: AtomicBool = AtomicBool::new(false);

pub fn note(note: Note) {
    match (&*SINK.lock().unwrap(), note) {
        (Some(sink), note) => sink(note),
        (None, Note::Line(line)) => println!("{line}"),
        _ => {}
    }
}

/// `println!` for the transcript.
#[macro_export]
macro_rules! out {
    ($($arg:tt)*) => { $crate::rt::note($crate::rt::Note::Line(format!($($arg)*))) };
}

/// Why `run` gave the hand back.
pub enum Stop {
    /// At a statement with a breakpoint or after a `step`, in the middle of a process: the
    /// location. `run` is still going on, and waits.
    Break(u32),
    /// `run` returned this.
    Done(bool),
}

static mut KERNEL: *mut Kernel = std::ptr::null_mut();

/// Makes `kernel` the one compiled code works on.
pub fn attach(kernel: &mut Kernel) {
    // SAFETY: single threaded; the kernel is boxed and outlives the compiled code's runs.
    unsafe { KERNEL = kernel };
}

fn k() -> &'static mut Kernel {
    // SAFETY: set by `Kernel::run` for its duration; the simulation is single threaded.
    unsafe { &mut *KERNEL }
}

/// Before a statement, when the kernel is armed: stops here if the statement has a
/// breakpoint or `step` is on, until the session lets `run` go on.
pub extern "C" fn rt_break(loc: i64, depth: i64, chain: i64) -> i64 {
    let k = k();
    // SAFETY: when not 0, `depth` is the address of the process's depth and of its limit.
    let deeper = || depth != 0 && unsafe { *(depth as *const i64) > *(depth as *const i64).add(1) };
    let step = k.step && k.over.is_none_or(|proc| proc != k.cur_proc || !deeper());
    if !step && k.breaks.get(loc as usize) != Some(&true) {
        return 0;
    }
    (k.step, k.over, k.stopped) = (false, None, (k.cur_proc, depth));
    k.stopped_at = (loc as u32, chain as u32);
    k.arm();
    k.transcript("");
    if let Some(w) = &mut k.vcd {
        let _ = w.flush();
    }
    if let Some((stopped, go)) = &k.gate {
        let _ = stopped.send(Stop::Break(loc as u32));
        if go.recv().is_err() {
            // The session dropped the design: this thread never goes on.
            loop {
                std::thread::park();
            }
        }
    }
    0
}

/// Whether two values are equal, without a call to `memcmp` for the short ones, which most
/// values are (a `std_logic` is one byte).
#[inline]
fn same(a: &[u8], b: &[u8]) -> bool {
    if a.len() <= 8 {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x == y)
    } else {
        a == b
    }
}

unsafe fn bytes<'a>(p: i64, len: i64) -> &'a [u8] {
    unsafe { std::slice::from_raw_parts(p as *const u8, len as usize) }
}

unsafe fn bytes_mut<'a>(p: i64, len: i64) -> &'a mut [u8] {
    unsafe { std::slice::from_raw_parts_mut(p as *mut u8, len as usize) }
}

/// A value in a radix: `symbolic`, `binary`, `hex`, `octal`, `decimal` or `unsigned`.
pub fn value_text(kind: &Kind, bytes: &[u8], radix: &str, enums: &[Vec<String>]) -> String {
    let number = |v: i64, bits: u32| match radix {
        "hex" => format!("{:X}", v as u64 & (u64::MAX >> (64 - bits))),
        "octal" => format!("{:o}", v as u64 & (u64::MAX >> (64 - bits))),
        "binary" => format!("{:b}", v as u64 & (u64::MAX >> (64 - bits))),
        "unsigned" => (v as u64 & (u64::MAX >> (64 - bits))).to_string(),
        _ => v.to_string(),
    };
    match kind {
        Kind::Int => number(i64::from_le_bytes(bytes[..8].try_into().unwrap()), 32),
        // shortcut: the shortest text that reads back as the same value; check Questa's digits.
        Kind::Real => format!("{:?}", f64::from_le_bytes(bytes[..8].try_into().unwrap())),
        Kind::Enum(e) => match (radix, enums[*e as usize].get(bytes[0] as usize)) {
            ("symbolic", Some(literal)) => literal.trim_matches('\'').to_string(),
            _ => number(bytes[0] as i64, 8),
        },
        Kind::Logic => {
            let known = bytes.iter().all(|b| matches!(b, 2 | 3 | 6 | 7));
            let digits = |per: usize| -> String {
                let pad = (per - bytes.len() % per) % per;
                let padded: Vec<u8> = [vec![2; pad], bytes.to_vec()].concat();
                let digit = |group: &[u8]| {
                    if group.iter().all(|b| *b == 4) {
                        return 'Z';
                    }
                    if !group.iter().all(|b| matches!(b, 2 | 3 | 6 | 7)) {
                        return 'X';
                    }
                    let v = group
                        .iter()
                        .fold(0, |acc, b| acc << 1 | (b % 4 == 3) as u32);
                    char::from_digit(v, 16).unwrap_or('X').to_ascii_uppercase()
                };
                padded.chunks(per).map(digit).collect()
            };
            match radix {
                "hex" => digits(4),
                "octal" => digits(3),
                "decimal" | "unsigned" if !known => "X".to_string(),
                "decimal" | "unsigned" => {
                    decode_big(bytes, radix == "decimal").map_or("X".into(), |v| v.to_string())
                }
                _ => (bytes.iter())
                    .map(|&b| b"UX01ZWLH-"[b as usize % 9] as char)
                    .collect(),
            }
        }
    }
}

pub fn fmt_time(fs: u64) -> String {
    for (div, unit) in [(FS_PER_NS, "ns"), (1000, "ps")] {
        if fs.is_multiple_of(div) {
            return format!("{} {unit}", fs / div);
        }
    }
    format!("{fs} fs")
}

impl Kernel {
    /// Memory that lives as long as the kernel, at a fixed address.
    pub fn alloc(&mut self, len: usize) -> *mut u8 {
        self.arena.push(vec![0u8; len.max(1)].into_boxed_slice());
        self.arena.last_mut().unwrap().as_mut_ptr()
    }

    /// How many pieces of memory were allocated so far.
    pub fn allocated(&self) -> usize {
        self.arena.len()
    }

    /// A subprogram compiled apart: its frame is given by `set_frame` once compiled.
    pub fn add_frame(&mut self) -> usize {
        self.frames.push(vec![]);
        self.frames.len() - 1
    }

    /// The frame is `slots`, and all that was allocated from `from` on.
    /// The memory of a call of a subprogram compiled apart: `slots`, and what was
    /// allocated from `from` on while it was compiled, but for the objects of packages
    /// first used there (`lasting`), which are not the call's.
    pub fn set_frame(&mut self, frame: usize, slots: &[(usize, usize)], from: usize) {
        let lasting =
            |i: &usize| (self.lasting.iter()).any(|r| r.0 >= from && (r.0..r.1).contains(i));
        let later = (from..self.arena.len())
            .filter(|i| !lasting(i))
            .map(|i| (self.arena[i].as_ptr() as usize, self.arena[i].len()));
        self.frames[frame] = slots.iter().copied().chain(later).collect();
    }

    pub fn add_probe(&mut self, probe: Probe) {
        self.nets[probe.net as usize]
            .probes
            .push(self.probes.len() as u32);
        self.probes.push(probe);
    }

    pub fn add_net(&mut self, len: usize, resolved: bool) -> u32 {
        let (cur, prev) = (self.alloc(len), self.alloc(len));
        self.nets.push(Net {
            probes: vec![],
            cur,
            prev,
            len,
            stamp: u64::MAX,
            drivers: vec![],
            waits: vec![],
            resolved,
            kind: 0,
            logic: vec![],
            user: vec![],
            dirty: false,
            watch: false,
            forced: vec![],
            touched: (0, 0),
            stale: (0, 0),
            cover: vec![],
            widest: 0,
            tracks: vec![],
        });
        self.nets.len() as u32 - 1
    }

    /// Keeps the history of `len` bytes of a net. `delay`: also makes the net of
    /// S'delayed(delay); `toggle`: that of S'transaction. Returns the track and that net.
    pub fn track(
        &mut self,
        net: u32,
        off: usize,
        len: usize,
        delay: Option<u64>,
        toggle: bool,
        calm: Option<(u64, bool)>,
    ) -> (u32, u32) {
        let mut made = NONE;
        let mut driver = None;
        if delay.is_some() || toggle || calm.is_some() {
            let one = toggle || calm.is_some();
            made = self.add_net(if one { 1 } else { len }, false);
            let d = self.add_driver(made);
            self.drive(d, 0, self.nets[made as usize].len);
            driver = Some(d);
        }
        self.tracks.push(Track {
            net,
            off,
            len,
            last_value: vec![0; len],
            event: (u64::MAX, u64::MAX),
            active: (u64::MAX, u64::MAX),
            follow: driver.zip(delay),
            toggle: driver.filter(|_| toggle),
            calm: driver.zip(calm).map(|(d, (t, quiet))| (d, t, quiet)),
        });
        let track = self.tracks.len() as u32 - 1;
        self.nets[net as usize].tracks.push(track);
        (track, made)
    }

    /// A transaction on some of the bytes `lo..hi` of a net, and an event if `changed`.
    fn tracked(&mut self, i: usize, lo: usize, hi: usize, stamp: u64, changed: bool) {
        let (cur, prev) = self.net_bytes(i);
        for t in self.nets[i].tracks.clone() {
            let track = &mut self.tracks[t as usize];
            let r = track.off..track.off + track.len;
            if r.start >= hi || lo >= r.end {
                continue;
            }
            let calm = track.calm.filter(|c| c.2 != changed);
            if !changed {
                track.active = (self.now, stamp);
                if let Some(d) = track.toggle {
                    // S'transaction changes in the cycle of the transaction itself.
                    let drv = &mut self.drivers[d as usize];
                    drv.val[0] = 1 - drv.val[0];
                    let made = drv.net as usize;
                    self.nets[made].touched = (0, 1);
                    self.settle(made, stamp);
                }
            } else if cur[r.clone()] != prev[r.clone()] {
                track.last_value.copy_from_slice(&prev[r.clone()]);
                track.event = (self.now, stamp);
                if let Some((d, delay)) = track.follow {
                    self.transact(d, 0, &cur[r], delay);
                }
            } else {
                continue;
            }
            if let Some((d, t, _)) = calm {
                // False in this cycle; true `t` later, or in the next cycle, unless
                // something happens again before.
                let drv = &mut self.drivers[d as usize];
                drv.pending.clear();
                drv.val[0] = 0;
                let made = drv.net as usize;
                self.nets[made].touched = (0, 1);
                self.settle(made, stamp);
                self.transact(d, 0, &[1], t);
            }
        }
    }

    /// Schedules a value on a driver, `delay` from now.
    fn transact(&mut self, drv: u32, off: usize, value: &[u8], delay: u64) {
        let d = &mut self.drivers[drv as usize];
        if delay == 0 {
            let at = off - d.base;
            d.next[at..at + value.len()].copy_from_slice(value);
            self.delta_q.push((drv, off as u32, value.len() as u32));
        } else {
            let at = self.now + delay;
            d.pending.push_back((at, off as u32, value.to_vec()));
            self.seq += 1;
            self.timed.push(Reverse((at, self.seq, Ev::Drv(drv))));
        }
    }

    pub fn add_driver(&mut self, net: u32) -> u32 {
        self.drivers.push(Driver {
            net,
            val: vec![],
            base: 0,
            spans: vec![],
            next: vec![],
            full: false,
            quiet: false,
            pending: VecDeque::new(),
            owners: vec![],
        });
        self.nets[net as usize]
            .drivers
            .push(self.drivers.len() as u32 - 1);
        self.drivers.len() as u32 - 1
    }

    /// The driver drives the bytes `lo..hi` of its net. Before the simulation starts.
    pub fn drive(&mut self, drv: u32, lo: usize, hi: usize) {
        let spans = &mut self.drivers[drv as usize].spans;
        if !spans.iter().any(|s| s.0 <= lo && hi <= s.1) {
            spans.push((lo, hi));
        }
        if let Some(proc) = self.compiling {
            let owners = &mut self.drivers[drv as usize].owners;
            if !owners.contains(&(proc, lo, hi)) {
                owners.push((proc, lo, hi));
            }
        }
    }

    /// The processes that drive any of the bytes `off..off + len` of a net: the path of
    /// each and where it is written, `file(line)`, or nothing when that is not known.
    pub fn drivers_of(&self, net: u32, off: usize, len: usize) -> Vec<(String, String)> {
        let drivers = self.nets[net as usize].drivers.iter();
        let owners = drivers.flat_map(|&d| &self.drivers[d as usize].owners);
        let hit = owners.filter(|o| o.1 < off + len && off < o.2);
        self.described(hit.map(|o| o.0))
    }

    /// The processes that wait on any of the bytes `off..off + len` of a net, by their
    /// sensitivity list or a `wait`.
    pub fn readers_of(&self, net: u32, off: usize, len: usize) -> Vec<(String, String)> {
        let on = |s: &&(u32, u32, u32)| {
            s.0 == net && (s.1 as usize) < off + len && off < (s.1 + s.2) as usize
        };
        let waits = self.waits.iter().filter(|w| w.sens.iter().any(|s| on(&s)));
        self.described(waits.map(|w| w.proc))
    }

    fn described(&self, procs: impl Iterator<Item = u32>) -> Vec<(String, String)> {
        let mut procs: Vec<u32> = procs.collect();
        procs.sort_unstable();
        procs.dedup();
        let of = |p: u32| &self.procs[p as usize];
        procs
            .iter()
            .map(|&p| (of(p).path.clone(), of(p).place.clone()))
            .collect()
    }

    pub fn add_proc(&mut self, path: String) -> u32 {
        self.procs.push(Proc {
            func: 0,
            path,
            place: String::new(),
            state: 0,
            waiting: NONE,
            token: 0,
            timed_out: false,
            queued: false,
            first: false,
        });
        self.procs.len() as u32 - 1
    }

    pub fn add_wait(&mut self, proc: u32) -> u32 {
        self.waits.push(Wait {
            proc,
            sens: vec![],
            edges: vec![],
        });
        self.waits.len() as u32 - 1
    }

    pub fn set_sens(&mut self, wait: u32, sens: Vec<(u32, u32, u32)>) {
        for &(net, _, _) in &sens {
            let waits = &mut self.nets[net as usize].waits;
            if !waits.contains(&wait) {
                waits.push(wait);
            }
        }
        self.waits[wait as usize].sens = sens;
    }

    /// The current and previous value of a net.
    fn net_bytes<'a>(&self, net: usize) -> (&'a mut [u8], &'a mut [u8]) {
        let n = &self.nets[net];
        // SAFETY: both buffers come from `alloc` with this length, are distinct, and live in
        // the arena, which is never shrunk while the kernel is used.
        unsafe {
            (
                std::slice::from_raw_parts_mut(n.cur, n.len),
                std::slice::from_raw_parts_mut(n.prev, n.len),
            )
        }
    }

    pub fn open_vcd(&mut self, path: &str) -> std::io::Result<()> {
        self.init();
        let mut w = std::io::BufWriter::new(std::fs::File::create(path)?);
        writeln!(w, "$timescale 1 fs $end")?;
        let mut vars: Vec<(&str, usize)> = self
            .probes
            .iter()
            .enumerate()
            .map(|(i, p)| (p.name.as_str(), i))
            .collect();
        vars.sort();
        let mut scope: Vec<&str> = vec![];
        for (name, i) in vars {
            let mut path: Vec<&str> = name.split('/').filter(|s| !s.is_empty()).collect();
            let leaf = path.pop().unwrap_or("?");
            let common = scope.iter().zip(&path).take_while(|(a, b)| a == b).count();
            for _ in common..scope.len() {
                writeln!(w, "$upscope $end")?;
            }
            for s in &path[common..] {
                writeln!(w, "$scope module {s} $end")?;
            }
            scope = path;
            let p = &self.probes[i];
            let (ty, bits) = match p.kind {
                Kind::Logic => ("wire", p.len),
                Kind::Enum(e) if self.enums[e as usize].len() == 2 => ("wire", 1),
                Kind::Real => ("real", 64),
                _ => ("integer", 32),
            };
            // A vector carries its range, as in ModelSim's files: `data [7:0]`.
            let range = match p.kind {
                Kind::Logic if p.len > 1 => {
                    let span = p.len as i64 - 1;
                    let right = if p.down { p.left - span } else { p.left + span };
                    format!(" [{}:{right}]", p.left)
                }
                _ => String::new(),
            };
            writeln!(w, "$var {ty} {bits} p{i} {leaf}{range} $end")?;
        }
        for _ in &scope {
            writeln!(w, "$upscope $end")?;
        }
        writeln!(w, "$enddefinitions $end\n#{}", self.now)?;
        self.vcd_time = self.now;
        self.vcd = Some(w);
        for i in 0..self.nets.len() {
            self.dump(i, true);
        }
        // A window reads the names right away.
        self.vcd.as_mut().unwrap().flush()
    }

    /// Records every probe from now on, for a window: the store, in a file at `path`.
    pub fn log(&mut self, path: &Path) -> std::io::Result<std::sync::Arc<crate::wave::Store>> {
        self.init();
        let sig = |p: &Probe| crate::wave::Sig {
            name: p.name.clone(),
            net: p.net,
            off: p.off,
            len: p.len,
            kind: p.kind.clone(),
            left: p.left,
            down: p.down,
            signed: p.signed,
        };
        let sigs = self.probes.iter().map(sig).collect();
        let store = crate::wave::Store::create(path, sigs, self.enums.clone())?;
        self.waves = Some(store.clone());
        for i in 0..self.nets.len() {
            self.dump(i, true);
        }
        Ok(store)
    }

    /// Writes the probes of a net whose bytes changed; all of them with `all`.
    fn dump(&mut self, net: usize, all: bool) {
        let (cur, prev) = self.net_bytes(net);
        if let Some(store) = &self.waves {
            let written = match all {
                true => (0, cur.len()),
                false => self.nets[net].stale,
            };
            (store.changes()).net(net, written, self.now, cur, (!all).then_some(&*prev));
        }
        if self.vcd.is_none() {
            return;
        }
        let mut text = String::new();
        for &i in &self.nets[net].probes {
            let p = &self.probes[i as usize];
            let (cur, prev) = (&cur[p.off..p.off + p.len], &prev[p.off..p.off + p.len]);
            if !all && cur == prev {
                continue;
            }
            text += &match p.kind {
                Kind::Logic => {
                    let bits: String = cur
                        .iter()
                        .map(|&b| b"xx01zx01x"[b as usize % 9] as char)
                        .collect();
                    if bits.len() == 1 {
                        format!("{bits}p{i}\n")
                    } else {
                        format!("b{bits} p{i}\n")
                    }
                }
                Kind::Enum(e) if self.enums[e as usize].len() == 2 => format!("{}p{i}\n", cur[0]),
                // shortcut: enumerations are dumped as their position, until the dump is FST or carries names.
                Kind::Enum(_) => format!("b{:b} p{i}\n", cur[0]),
                Kind::Real => format!(
                    "r{:?} p{i}\n",
                    f64::from_le_bytes(cur[..8].try_into().unwrap())
                ),
                Kind::Int => format!(
                    "b{:b} p{i}\n",
                    i64::from_le_bytes(cur[..8].try_into().unwrap()) as u32
                ),
            };
        }
        if text.is_empty() {
            return;
        }
        let w = self.vcd.as_mut().unwrap();
        if self.vcd_time != self.now {
            self.vcd_time = self.now;
            let _ = writeln!(w, "#{}", self.now);
        }
        let _ = write!(w, "{text}");
    }

    /// Computes the initial values. Runs once, before the first cycle or dump.
    pub fn init(&mut self) {
        // SAFETY: single threaded; compiled code reaches the kernel through this pointer.
        unsafe { KERNEL = self };
        if self.initialized {
            return;
        }
        self.initialized = true;
        for f in self.inits.clone() {
            // SAFETY: `f` is a finalized function of this signature.
            unsafe { std::mem::transmute::<usize, extern "C" fn() -> i64>(f)() };
        }
        let (declared, firsts) = self.port_values();
        // Before any event, the last value is the first one, and S'delayed has it too.
        for t in 0..self.tracks.len() {
            let track = &self.tracks[t];
            let (off, len, follow) = (track.off, track.len, track.follow);
            let value = self.net_bytes(track.net as usize).0[off..off + len].to_vec();
            if let Some((d, _)) = follow {
                let made = self.drivers[d as usize].net as usize;
                self.net_bytes(made).0.copy_from_slice(&value);
            }
            // Nothing happened yet: S'stable and S'quiet are true.
            if let Some((d, ..)) = self.tracks[t].calm {
                let made = self.drivers[d as usize].net as usize;
                self.net_bytes(made).0[0] = 1;
            }
            self.tracks[t].last_value = value;
        }
        for i in 0..self.nets.len() {
            let (cur, prev) = self.net_bytes(i);
            prev.copy_from_slice(cur);
        }
        for (i, d) in self.drivers.iter_mut().enumerate() {
            let n = &mut self.nets[d.net as usize];
            d.spans.sort();
            // Whether the spans, one after the other, leave no byte out.
            let reach = d
                .spans
                .iter()
                .try_fold(0, |end, s| (s.0 <= end).then_some(end.max(s.1)));
            d.full = reach == Some(n.len);
            let lo = d.spans.first().map_or(0, |s| s.0);
            let hi = d.spans.iter().map(|s| s.1).max().unwrap_or(lo);
            d.base = lo;
            // SAFETY: as in `net_bytes`.
            d.val = unsafe { std::slice::from_raw_parts(n.cur.add(lo), hi - lo) }.to_vec();
            // A driver starts from the value its signal was declared with, or from the
            // default value of the port that its process assigns.
            if let Some(was) = declared.get(&d.net) {
                d.val.copy_from_slice(&was[lo..hi]);
            }
            for (&(_, b), &v) in firsts.range((i as u32, 0)..(i as u32 + 1, 0)) {
                d.val[b - lo] = v;
            }
            d.next = d.val.clone();
            n.cover.extend(d.spans.iter().map(|s| (s.0, s.1, i as u32)));
        }
        for n in &mut self.nets {
            let lone = matches!(n.drivers.as_slice(), [d] if self.drivers[*d as usize].full);
            // A resolution function of the design is called for one driver too.
            if lone && n.user.is_empty() && n.kind == 0 {
                n.cover = vec![];
            }
            n.cover.sort();
            n.widest = n.cover.iter().map(|c| c.1 - c.0).max().unwrap_or(0);
        }
        // Two sources for a signal that has no resolution function is an error of the design.
        for i in 0..self.nets.len() {
            let n = &self.nets[i];
            if n.resolved || !n.user.is_empty() {
                continue;
            }
            let (mut end, mut owner) = (0, NONE);
            for &(from, to, d) in &n.cover {
                let shared = (from..to.min(end)).find(|b| n.logic.get(*b) != Some(&true));
                if let (Some(b), true) = (shared, d != owner) {
                    // The probe of the element: the last one that starts at or before it.
                    let probes = n.probes.iter().map(|p| &self.probes[*p as usize]);
                    let probe = probes.filter(|p| p.off <= b).max_by_key(|p| p.off);
                    let name = probe.map_or("", |p| p.name.as_str());
                    self.transcript(&format!(
                        "** Error: Nonresolved signal {name} has multiple sources.\nError loading design"
                    ));
                    self.end(2);
                }
                if to > end {
                    (end, owner) = (to, d);
                }
            }
        }
        // The first value of such a signal is what its function makes of its drivers.
        for i in (0..self.nets.len()).filter(|i| !self.nets[*i].user.is_empty()) {
            let (cur, prev) = self.net_bytes(i);
            let mut new = cur.to_vec();
            self.user_resolve(i, 0, new.len(), &mut new);
            cur.copy_from_slice(&new);
            prev.copy_from_slice(&new);
        }
    }

    /// The first values that ports give: see [`PortInit`]. Gives the nets concerned their
    /// first value, and returns the value each was declared with and, for the drivers that
    /// start from another one, that value by driver and byte.
    #[allow(clippy::type_complexity)]
    fn port_values(&mut self) -> (HashMap<u32, Vec<u8>>, BTreeMap<(u32, usize), u8>) {
        let ports = std::mem::take(&mut self.port_inits);
        let (mut declared, mut firsts) = (HashMap::new(), BTreeMap::new());
        let mut of_net: HashMap<u32, Vec<usize>> = HashMap::new();
        for (i, p) in ports.iter().enumerate() {
            of_net.entry(p.net).or_default().push(i);
        }
        // The bytes that a port nobody drives holds, and their value.
        let mut held: BTreeMap<(u32, usize), u8> = BTreeMap::new();
        for (i, p) in ports.iter().enumerate() {
            let inside = |proc: u32| p.procs.0 <= proc && proc < p.procs.1;
            for (b, &v) in (p.off..).zip(&p.default) {
                let mut driven = false;
                for &d in &self.nets[p.net as usize].drivers {
                    let owners = &self.drivers[d as usize].owners;
                    if owners.iter().any(|o| inside(o.0) && o.1 <= b && b < o.2) {
                        // A port further in, bound later, gives its own value instead.
                        firsts.insert((d, b), v);
                        driven = true;
                    }
                }
                // Not a source of its own when a port further in is on this byte.
                let further = |q: &PortInit| {
                    p.procs.0 <= q.procs.0
                        && q.procs.1 <= p.procs.1
                        && q.off <= b
                        && b < q.off + q.default.len()
                };
                let later = of_net[&p.net].iter().filter(|j| **j > i);
                if !driven && !later.into_iter().any(|j| further(&ports[*j])) {
                    held.insert((p.net, b), v);
                }
            }
        }
        // A byte that is resolved takes such a port as one more driver, which never
        // changes; another byte just starts from the value, when nothing drives it.
        let mut fixed: HashMap<u32, u32> = HashMap::new();
        for (&(net, b), &v) in &held {
            let n = &self.nets[net as usize];
            let resolved = n.resolved || n.logic.get(b) == Some(&true) || !n.user.is_empty();
            let spans = (n.drivers.iter()).flat_map(|d| &self.drivers[*d as usize].spans);
            let driven = spans.into_iter().any(|s| s.0 <= b && b < s.1);
            declared
                .entry(net)
                .or_insert_with(|| self.net_bytes(net as usize).0.to_vec());
            if resolved {
                let d = *fixed.entry(net).or_insert_with(|| self.add_driver(net));
                self.drivers[d as usize].spans.push((b, b + 1));
                firsts.insert((d, b), v);
            } else if !driven {
                self.net_bytes(net as usize).0[b] = v;
            }
        }
        // The first value of each net that a driver does not start from its own value.
        let mut nets: Vec<u32> = firsts
            .keys()
            .map(|k| self.drivers[k.0 as usize].net)
            .collect();
        nets.sort_unstable();
        nets.dedup();
        for net in nets {
            let was = declared
                .entry(net)
                .or_insert_with(|| self.net_bytes(net as usize).0.to_vec());
            let n = &self.nets[net as usize];
            let (mut new, mut owner) = (self.net_bytes(net as usize).0.to_vec(), vec![NONE; n.len]);
            for &d in &n.drivers {
                for b in (self.drivers[d as usize].spans.iter()).flat_map(|s| s.0..s.1) {
                    let v = firsts.get(&(d, b)).copied().unwrap_or(was[b]);
                    if owner[b] == NONE {
                        new[b] = v;
                    } else if n.resolved || n.logic.get(b) == Some(&true) {
                        new[b] = RESOLVE[new[b] as usize * 9 + v as usize];
                    } else if d < owner[b] {
                        new[b] = v;
                    }
                    owner[b] = owner[b].min(d);
                }
            }
            self.net_bytes(net as usize).0.copy_from_slice(&new);
        }
        (declared, firsts)
    }

    /// Runs until `until` (exclusive), a `finish`, or until nothing is scheduled. True when
    /// it paused before that, at the end of a cycle that changed a watched net: the caller
    /// calls again to go on.
    pub fn run(&mut self, until: Option<u64>) -> bool {
        self.until = until;
        self.init();
        if !self.started {
            self.started = true;
            self.runnable = (0..self.procs.len() as u32).collect();
            self.runnable
                .sort_by_key(|p| self.late.get(p).copied().unwrap_or(0));
            self.run_procs();
        }
        while !self.finished {
            // A Verilog blocking assignment wakes processes without a transaction.
            if self.delta_q.is_empty() && self.runnable.is_empty() {
                if !self.postponed.is_empty() {
                    // The end of the time step: `$monitor`.
                    for p in std::mem::take(&mut self.postponed) {
                        self.procs[p as usize].queued = true;
                        self.runnable.push(p);
                    }
                    self.run_procs();
                    continue;
                }
                let Some(Reverse((t, _, _))) = self.timed.peek() else {
                    break;
                };
                let t = *t;
                if self.until.is_some_and(|u| t >= u) {
                    break;
                }
                self.now = t;
                self.delta = 0;
            } else {
                self.delta += 1;
                if self.delta > 10_000 {
                    self.transcript(&format!(
                        "** Error: iteration limit 10000 reached at time {}.",
                        fmt_time(self.now)
                    ));
                    self.errors += 1;
                    self.finished = true;
                    break;
                }
            }
            self.cycle += 1;
            let mut updates = std::mem::take(&mut self.delta_q);
            let mut forced = vec![];
            while self
                .timed
                .peek()
                .is_some_and(|Reverse((t, _, _))| *t == self.now)
            {
                match self.timed.pop().unwrap().0.2 {
                    Ev::Drv(d) => {
                        while self.drivers[d as usize]
                            .pending
                            .front()
                            .is_some_and(|p| p.0 <= self.now)
                        {
                            let pending = &mut self.drivers[d as usize].pending;
                            let (_, off, bytes) = pending.pop_front().unwrap();
                            if off == NONE {
                                // A `null` transaction.
                                updates.push((d, NONE, 0));
                                continue;
                            }
                            let at = off as usize - self.drivers[d as usize].base;
                            self.drivers[d as usize].next[at..at + bytes.len()]
                                .copy_from_slice(&bytes);
                            updates.push((d, off, bytes.len() as u32));
                        }
                    }
                    Ev::Proc(p, token) => {
                        let proc = &mut self.procs[p as usize];
                        if proc.token == token && proc.waiting != NONE && !proc.queued {
                            proc.timed_out = true;
                            proc.queued = true;
                            self.runnable.push(p);
                        }
                    }
                    Ev::Force(force, step) => forced.push((force, step)),
                }
            }
            self.update(&updates, self.cycle);
            // The buffer is kept for the next cycle, with what the update queued meanwhile.
            updates.clear();
            updates.append(&mut self.delta_q);
            self.delta_q = updates;
            for (force, step) in forced {
                self.force_step(force, step, self.cycle);
            }
            // In their order: one may read another made before it.
            for i in 0..self.implied.len() {
                let (f, reads) = &self.implied[i];
                if reads
                    .iter()
                    .any(|&n| self.nets[n as usize].stamp == self.cycle)
                {
                    // SAFETY: `f` is a finalized function of this signature.
                    unsafe { std::mem::transmute::<usize, extern "C" fn() -> i64>(*f)() };
                }
            }
            self.run_procs();
            if std::mem::take(&mut self.hit) || STOP.load(Ordering::Relaxed) {
                return true;
            }
        }
        if let Some(u) = self.until.filter(|_| !self.finished) {
            self.now = u;
        }
        if let Some(w) = &mut self.vcd {
            let _ = writeln!(w, "#{}", self.now);
            let _ = w.flush();
        }
        if let Some(store) = &self.waves {
            store.set_now(self.now);
        }
        self.transcript("");
        false
    }

    /// The address of the byte that tells compiled code to call `rt_break`.
    pub fn armed(&mut self) -> *mut u8 {
        if self.armed.is_none() {
            self.armed = Some(self.alloc(1));
        }
        self.armed.unwrap()
    }

    fn arm(&mut self) {
        let on = self.step || self.breaks.contains(&true);
        // SAFETY: a byte of the arena, which lives as long as the kernel.
        unsafe { *self.armed() = on as u8 };
    }

    /// Nothing was done yet that loading the design again would lose.
    pub fn pristine(&self) -> bool {
        !self.started && self.forces.is_empty() && self.vcd.is_none()
    }

    /// `bp` and `bd`: sets or removes the breakpoint of the statements of a line. Gives how
    /// many statements the line has; `file` may be the end of the path.
    pub fn set_break(&mut self, file: &str, line: &str, on: bool) -> usize {
        self.breaks.resize(self.locs.len(), false);
        let mut found = 0;
        for (i, loc) in self.locs.iter().enumerate() {
            let path = loc.strip_suffix(&format!("({line})"));
            if path.is_some_and(|p| Path::new(p).ends_with(file)) {
                self.breaks[i] = on;
                found += 1;
            }
        }
        self.arm();
        found
    }

    /// The source files that have statements.
    pub fn sources(&self) -> Vec<String> {
        let files = self.locs.iter().filter_map(|loc| loc.rsplit_once('('));
        let mut files: Vec<String> = files.map(|(file, _)| file.to_string()).collect();
        files.sort();
        files.dedup();
        files
    }

    /// The lines with a breakpoint, as `file(line)`.
    pub fn breaks(&self) -> Vec<&str> {
        let set = self.breaks.iter().zip(&self.locs).filter(|(on, _)| **on);
        let mut lines: Vec<&str> = set.map(|(_, loc)| loc.as_str()).collect();
        lines.dedup();
        lines
    }

    /// `step`: the next statement stops, as a breakpoint does.
    pub fn step(&mut self) {
        self.step = true;
        self.arm();
    }

    /// The calls that lead to the statement of the last stop, innermost first: each entry is
    /// `name at file(line)`, the last one the process.
    pub fn stack(&self) -> Vec<String> {
        let (mut at, mut chain) = self.stopped_at;
        let mut calls = self.calls.iter().rev();
        let mut out = vec![];
        let place = |at: u32| self.locs.get(at as usize).cloned().unwrap_or_default();
        'chains: loop {
            for (name, call) in self.chains.get(chain as usize).into_iter().flatten() {
                out.push(format!("{name} at {}", place(at)));
                if *call != APART {
                    at = *call;
                } else if let Some(&(loc, outer)) = calls.next() {
                    // Compiled apart: the running code knows who called it.
                    (at, chain) = (loc, outer);
                    continue 'chains;
                } else {
                    return out;
                }
            }
            break;
        }
        let process = self.procs.get(self.stopped.0 as usize);
        out.push(format!(
            "{} at {}",
            process.map_or("", |p| p.path.as_str()),
            place(at)
        ));
        out
    }

    /// The variables of the process of the last stop: the name shown, the value, its radix
    /// (a vector in hexadecimal, as the window shows signals) and the name `change` takes.
    pub fn locals_now(&self) -> Vec<[String; 4]> {
        let shown = |v: &Var| {
            let radix = match v.kind {
                Kind::Logic if v.len > 1 => "hex",
                _ => "symbolic",
            };
            let name = match v.scope.as_str() {
                "" => v.name.clone(),
                scope => format!("{scope}.{}", v.name),
            };
            [
                name,
                self.examine_var(v, radix),
                radix.to_string(),
                v.name.clone(),
            ]
        };
        self.locals(self.stopped.0).map(shown).collect()
    }

    /// The variables of a process.
    pub fn locals(&self, proc: u32) -> impl Iterator<Item = &Var> {
        self.vars.iter().filter(move |v| v.proc == proc)
    }

    /// A variable by name: `/top/process/name`, or the bare name of one of the process of the
    /// last stop (the locals of the innermost subprogram first).
    pub fn var(&self, name: &str) -> Option<&Var> {
        let wanted = name
            .strip_prefix("sim:")
            .unwrap_or(name)
            .trim_start_matches('/');
        let top = self
            .procs
            .first()
            .map_or("", |p| p.path.trim_start_matches('/'));
        let top = top.split('/').next().unwrap_or_default();
        let full = |v: &&Var| {
            let path = self
                .procs
                .get(v.proc as usize)
                .map_or("", |p| p.path.as_str());
            let have = format!("{}/{}", path.trim_start_matches('/'), v.name);
            v.scope.is_empty()
                && (have.eq_ignore_ascii_case(wanted)
                    || have.eq_ignore_ascii_case(&format!("{top}/{wanted}")))
        };
        let inner = self
            .chains
            .get(self.stopped_at.1 as usize)
            .and_then(|c| c.first());
        let local = |scope: &str| {
            self.locals(self.stopped.0)
                .find(|v| v.scope == scope && v.name.eq_ignore_ascii_case(wanted))
        };
        (self.vars.iter().find(full))
            .or_else(|| inner.and_then(|(scope, _)| local(scope)))
            .or_else(|| local(""))
    }

    /// Gives a variable of the stopped process a value, as `change` does; `None` when there
    /// is no such variable.
    pub fn set_var(&mut self, name: &str, text: &str) -> Option<Result<(), String>> {
        let var = self.var(name)?.clone();
        let probe = Probe {
            name: var.name.clone(),
            net: 0,
            off: 0,
            len: var.len,
            kind: var.kind.clone(),
            left: var.left,
            down: var.down,
            signed: false,
        };
        let bytes = match self.parse(&probe, text) {
            Ok(bytes) if bytes.len() == var.len => bytes,
            Ok(_) => return Some(Err(format!("`{text}` does not fit `{name}`"))),
            Err(e) => return Some(Err(e)),
        };
        // SAFETY: a variable is `len` bytes of the arena, which lives as long as the kernel.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), var.addr as *mut u8, var.len) };
        Some(Ok(()))
    }

    /// The value of a variable now, as `examine` gives it.
    pub fn examine_var(&self, var: &Var, radix: &str) -> String {
        // SAFETY: a variable is memory of the arena, which lives as long as the kernel.
        let bytes = unsafe { std::slice::from_raw_parts(var.addr as *const u8, var.len) };
        value_text(&var.kind, bytes, radix, &self.enums)
    }

    /// A memory as `examine` gives it: `{v0 v1 ...}`, or one element for `name(3)` or `name[3]`.
    pub fn examine_array(&mut self, name: &str, radix: &str) -> Option<String> {
        let name = name
            .strip_prefix("sim:")
            .unwrap_or(name)
            .trim_start_matches('/');
        let (base, index) = match name.strip_suffix([')', ']']) {
            Some(open) => {
                let (base, index) = open.rsplit_once(['(', '['])?;
                (base, Some(index.trim().parse::<i64>().ok()?))
            }
            None => (name, None),
        };
        let slashes = base.replace('.', "/");
        let top = self
            .procs
            .first()
            .map_or("", |p| p.path.trim_start_matches('/'));
        let top = top.split('/').next().unwrap_or_default().to_string();
        let found = self.arrays.iter().find(|a| {
            let have = a.name.trim_start_matches('/');
            [base, &slashes].iter().any(|n| {
                have.eq_ignore_ascii_case(n) || have.eq_ignore_ascii_case(&format!("{top}/{n}"))
            })
        });
        let a = found?.clone();
        let element = |k: &mut Self, i: usize| {
            let bytes = k.peek(a.net, a.off + i * a.elem, a.elem).to_vec();
            value_text(&a.kind, &bytes, radix, &k.enums)
        };
        match index {
            Some(index) => {
                let i = if a.down {
                    a.left - index
                } else {
                    index - a.left
                };
                (0..a.count as i64)
                    .contains(&i)
                    .then(|| element(self, i as usize))
            }
            None => {
                let all: Vec<String> = (0..a.count).map(|i| element(self, i)).collect();
                Some(format!("{{{}}}", all.join(" ")))
            }
        }
    }

    /// `len` bytes of a net from `off`, as they are now: the elements of a memory.
    pub fn peek(&mut self, net: u32, off: usize, len: usize) -> &[u8] {
        self.init();
        let (cur, _) = self.net_bytes(net as usize);
        &cur[off.min(cur.len())..(off + len).min(cur.len())]
    }

    /// `step -over`: as `step`, but the subprograms that the statement calls run through.
    pub fn step_over(&mut self) {
        let (proc, depth) = self.stopped;
        if depth != 0 {
            // SAFETY: as in `rt_break`, which gave this address.
            unsafe { *(depth as *mut i64).add(1) = *(depth as *const i64) };
            self.over = Some(proc);
        }
        self.step();
    }

    /// Whether a breakpoint or `step` can stop the next `run`.
    pub fn is_armed(&mut self) -> bool {
        // SAFETY: as in `arm`.
        unsafe { *self.armed() != 0 }
    }

    /// The process that runs and the text of a location, for "Break in".
    pub fn whereabouts(&self, loc: u32) -> (&str, &str) {
        let path = self.procs.get(self.cur_proc as usize);
        (
            path.map_or("", |p| p.path.as_str()),
            &self.locs[loc as usize],
        )
    }

    /// A `when` reads this net.
    pub fn watch(&mut self, net: u32) {
        self.nets[net as usize].watch = true;
    }

    /// The bytes of a probe now.
    pub fn bytes(&mut self, probe: &Probe) -> Vec<u8> {
        self.init();
        let (cur, _) = self.net_bytes(probe.net as usize);
        cur[probe.off..probe.off + probe.len].to_vec()
    }

    /// `force`: part of a net takes `values` in turn, each after its delay from now, again
    /// every `period` if it is not 0, until `cancel` from now if given or `noforce`.
    pub fn force(
        &mut self,
        (net, off): (u32, usize),
        values: Vec<(u64, Vec<u8>)>,
        period: u64,
        cancel: Option<u64>,
        deposit: bool,
    ) {
        self.init();
        // It replaces a force on the same part; the value stays until its first step.
        for f in self
            .forces
            .iter_mut()
            .filter(|f| f.net == net && f.off == off)
        {
            f.live = false;
        }
        let id = self.forces.len() as u32;
        let mut steps: Vec<(u64, Vec<u8>)> = values;
        steps.extend(cancel.map(|after| (after, vec![])));
        self.forces.push(Force {
            net,
            off,
            values: steps.iter().map(|s| s.1.clone()).collect(),
            period,
            deposit,
            live: true,
        });
        for (step, (delay, value)) in steps.iter().enumerate() {
            // The end of a force does not come again with the period.
            if *delay == 0 && !value.is_empty() {
                // What it wakes runs in the next cycle, and sees the event there.
                self.force_step(id, step as u32, self.cycle + 1);
            } else {
                self.seq += 1;
                let event = Ev::Force(id, step as u32);
                self.timed
                    .push(Reverse((self.now + delay, self.seq, event)));
            }
        }
    }

    /// `noforce`: the drivers of this part of a net have it again.
    pub fn noforce(&mut self, net: u32, off: usize, len: usize) {
        self.init();
        for f in self
            .forces
            .iter_mut()
            .filter(|f| f.net == net && f.off == off)
        {
            f.live = false;
        }
        let n = &mut self.nets[net as usize];
        let before = n.forced.len();
        n.forced
            .retain(|(at, bytes)| *at != off || bytes.len() != len);
        if n.forced.len() != before {
            n.touched = (off, off + len);
            self.settle(net as usize, self.cycle + 1);
        }
    }

    fn force_step(&mut self, id: u32, step: u32, stamp: u64) {
        let f = &self.forces[id as usize];
        if !f.live {
            return;
        }
        let (net, off, period, deposit) = (f.net, f.off, f.period, f.deposit);
        let value = f.values[step as usize].clone();
        if value.is_empty() {
            let len = f.values[0].len();
            return self.noforce(net, off, len);
        }
        if period > 0 {
            self.seq += 1;
            let event = Ev::Force(id, step);
            self.timed
                .push(Reverse((self.now + period, self.seq, event)));
        }
        let n = &mut self.nets[net as usize];
        n.forced
            .retain(|(at, bytes)| *at != off || bytes.len() != value.len());
        n.touched = (off, off + value.len());
        n.forced.push((off, value));
        self.settle(net as usize, stamp);
        if deposit {
            self.nets[net as usize].forced.pop();
        }
    }

    /// The probe of this name: `/top/dut/signal`, also written `sim:/top/dut/signal`,
    /// `top.dut.signal`, or without the top.
    pub fn probe(&self, name: &str) -> Option<&Probe> {
        let name = name.strip_prefix("sim:").unwrap_or(name);
        // The dots of a hierarchical name of Verilog; those of a record element stay.
        let slashes = name.replace('.', "/");
        let top = self.probes.first()?.name.trim_start_matches('/');
        let top = top.split('/').next().unwrap_or_default();
        [name.to_string(), slashes]
            .iter()
            .flat_map(|n| {
                let n = n.trim_start_matches('/');
                [format!("/{n}"), format!("/{top}/{n}")]
            })
            .find_map(|wanted| {
                let same = |p: &&Probe| {
                    let have = p.name.trim_start_matches('/');
                    format!("/{have}").eq_ignore_ascii_case(&wanted)
                };
                self.probes.iter().find(same)
            })
    }

    /// `examine` of a record or of an array that is split into its elements: their values
    /// as `{a b c}`, or as one word when each is a character (`1010`, `abc`).
    pub fn examine_group(&mut self, name: &str, radix: &str) -> Option<String> {
        let asked = name.strip_prefix("sim:").unwrap_or(name);
        let asked = asked.trim_start_matches('/');
        // The full name of the whole, from any of its elements: `/top/s` of `/top/s(1).a`.
        let whole = self.probes.iter().find_map(|p| {
            let cuts = p.name.match_indices(['(', '.']).map(|(i, _)| &p.name[..i]);
            let same = |w: &&str| {
                let w = w.trim_start_matches('/');
                let below = w.split_once('/').map(|(_, rest)| rest);
                w.eq_ignore_ascii_case(asked)
                    || below.is_some_and(|r| r.eq_ignore_ascii_case(asked))
            };
            cuts.rev().find(same).map(|w| (p.net, w.to_string()))
        });
        let (net, whole) = whole?;
        let inside = |p: &&Probe| {
            let rest = p.name.strip_prefix(whole.as_str());
            p.net == net && rest.is_some_and(|r| r.starts_with(['(', '.']))
        };
        let parts: Vec<Probe> = self.probes.iter().filter(inside).cloned().collect();
        let values: Vec<String> = parts.iter().map(|p| self.examine(p, radix)).collect();
        // A bit_vector or a string: enumeration values of one character each.
        let chars = parts.iter().all(|p| matches!(p.kind, Kind::Enum(_)))
            && values.iter().all(|v| v.chars().count() == 1);
        Some(match chars {
            true => values.concat(),
            false => format!("{{{}}}", values.join(" ")),
        })
    }

    /// `examine`: the value of a probe now, in a radix: `symbolic`, `binary`, `hex`, `octal`,
    /// `decimal` or `unsigned`.
    /// shortcut: plain digits for VHDL and Verilog alike; not compared with ModelSim.
    pub fn examine(&mut self, probe: &Probe, radix: &str) -> String {
        self.init();
        let (cur, _) = self.net_bytes(probe.net as usize);
        let bytes = &cur[probe.off..probe.off + probe.len];
        value_text(&probe.kind, bytes, radix, &self.enums)
    }

    /// The bytes that a text is as a value of a probe, for `force`: `1`, `1010`, `16#A5`,
    /// `8'hA5`, `10#12`, a number for an integer, a literal for an enumeration.
    pub fn parse(&self, probe: &Probe, text: &str) -> Result<Vec<u8>, String> {
        let bad = || format!("`{text}` is not a value for `{}`", probe.name);
        // `16#A5#` or `16#A5` of VHDL, `8'hA5` of Verilog.
        let based = match (text.split_once('#'), text.split_once('\'')) {
            (Some((radix, digits)), _) => Some((
                radix.parse::<u32>().map_err(|_| bad())?,
                digits.trim_end_matches('#'),
            )),
            (_, Some((_, digits))) if !digits.is_empty() => {
                let radix = match digits.as_bytes()[0].to_ascii_lowercase() {
                    b'h' => 16,
                    b'd' => 10,
                    b'o' => 8,
                    b'b' => 2,
                    _ => return Err(bad()),
                };
                Some((radix, &digits[1..]))
            }
            _ => None,
        };
        match &probe.kind {
            Kind::Real => {
                let v = text.parse::<f64>().map_err(|_| bad())?;
                Ok(v.to_le_bytes().to_vec())
            }
            Kind::Int => {
                let v = match based {
                    Some((radix, digits)) => i64::from_str_radix(digits, radix),
                    None => text.parse::<i64>(),
                };
                Ok(v.map_err(|_| bad())?.to_le_bytes().to_vec())
            }
            Kind::Enum(e) => {
                let same = |l: &String| l.trim_matches('\'').eq_ignore_ascii_case(text);
                let at = self.enums[*e as usize].iter().position(same);
                Ok(vec![at.ok_or_else(bad)? as u8])
            }
            Kind::Logic => {
                let mut bits = vec![];
                match based {
                    Some((10, digits)) => {
                        let v = digits.parse::<i128>().map_err(|_| bad())?;
                        bits = vec![0; probe.len];
                        encode(&mut bits, v);
                    }
                    Some((radix @ (2 | 8 | 16), digits)) => {
                        let per = radix.trailing_zeros() as usize;
                        for c in digits.chars().filter(|c| *c != '_') {
                            match (c.to_digit(radix), c.to_ascii_lowercase()) {
                                (Some(v), _) => {
                                    bits.extend((0..per).rev().map(|i| 2 + (v >> i & 1) as u8))
                                }
                                (None, 'x') => bits.extend(vec![1; per]),
                                (None, 'z') => bits.extend(vec![4; per]),
                                _ => return Err(bad()),
                            }
                        }
                        // The leftmost digit may hold more bits than the value has.
                        let extra = bits.len().saturating_sub(probe.len);
                        if bits[..extra].iter().any(|b| *b != 2) {
                            return Err(bad());
                        }
                        bits.drain(..extra);
                        bits = [vec![2; probe.len - bits.len()], bits].concat();
                    }
                    Some(_) => return Err(bad()),
                    None => {
                        for c in text.chars() {
                            let at = "UX01ZWLH-".find(c.to_ascii_uppercase());
                            bits.push(at.ok_or_else(bad)? as u8);
                        }
                    }
                }
                match bits.len() == probe.len {
                    true => Ok(bits),
                    false => Err(format!(
                        "`{text}` has {} bits, `{}` has {}",
                        bits.len(),
                        probe.name,
                        probe.len
                    )),
                }
            }
        }
    }

    /// Applies a batch of transactions, then wakes the processes that wait
    /// on what changed. Only the bytes the batch touches are looked at: a
    /// memory held in a signal costs what is written, not its size.
    fn update(&mut self, updates: &[(u32, u32, u32)], stamp: u64) {
        let mut dirty = std::mem::take(&mut self.dirty);
        for &(d, off, len) in updates {
            let drv = &mut self.drivers[d as usize];
            // A `null` transaction disconnects the driver; a value connects it again.
            drv.quiet = off == NONE;
            let r = match drv.quiet {
                true => drv.base..drv.base + drv.val.len(),
                false => {
                    let r = off as usize..(off + len) as usize;
                    let own = r.start - drv.base..r.end - drv.base;
                    drv.val[own.clone()].copy_from_slice(&drv.next[own]);
                    r
                }
            };
            let net = &mut self.nets[drv.net as usize];
            if !net.dirty {
                net.dirty = true;
                net.touched = (r.start, r.end);
                dirty.push(drv.net as usize);
            } else {
                net.touched = (net.touched.0.min(r.start), net.touched.1.max(r.end));
            }
        }
        for &i in &dirty {
            self.settle(i, stamp);
        }
        dirty.clear();
        self.dirty = dirty;
    }

    /// Calls the resolution functions of the design for the elements of net `i` within
    /// `lo..hi`, with the values of the drivers of each; `new` holds those bytes.
    fn user_resolve(&self, i: usize, lo: usize, hi: usize, new: &mut [u8]) {
        let net = &self.nets[i];
        for r in (net.user.iter()).filter(|r| r.off >= lo && r.off + r.size <= hi) {
            let mut vals = vec![];
            let mut count = 0i64;
            // A driver counts when it drives a part of the value: a process may assign a
            // composite resolved as one value element by element.
            for drv in net.drivers.iter().map(|d| &self.drivers[*d as usize]) {
                let (end, held) = (r.off + r.size, drv.base + drv.val.len());
                let drives = drv.spans.iter().any(|s| s.0 < end && r.off < s.1);
                if drives && drv.base <= r.off && end <= held && !drv.quiet {
                    vals.extend_from_slice(&drv.val[r.off - drv.base..][..r.size]);
                    count += 1;
                }
            }
            // Without a driver the signal keeps its value, but a `bus`: its function tells
            // what no driver makes.
            if count == 0 && net.kind != 1 {
                continue;
            }
            // SAFETY: `buf` is 24 bytes of kernel memory set aside for this function,
            // which reads `count` values of `size` bytes and writes one after them.
            unsafe {
                *(r.buf as *mut i64) = count;
                *((r.buf + 8) as *mut i64) = vals.as_ptr() as i64;
                std::mem::transmute::<usize, extern "C" fn() -> i64>(r.f)();
                let out = std::slice::from_raw_parts((r.buf + 16) as *const u8, r.size);
                new[r.off - lo..][..r.size].copy_from_slice(out);
            }
        }
    }

    /// Gives a net the value of its drivers, and of what is forced, over the bytes that are
    /// `touched`; then wakes the processes that wait on what changed.
    fn settle(&mut self, i: usize, stamp: u64) {
        let (mut new, mut owner) = std::mem::take(&mut self.scratch);
        self.settle_with(i, stamp, &mut new, &mut owner);
        self.scratch = (new, owner);
    }

    fn settle_with(&mut self, i: usize, stamp: u64, new: &mut Vec<u8>, owner: &mut Vec<u32>) {
        {
            let (cur, prev) = self.net_bytes(i);
            let net = &self.nets[i];
            let (mut lo, mut hi) = net.touched;
            // A value resolved as a whole is computed again when a part of it changes.
            for r in &net.user {
                if r.off < hi && lo < r.off + r.size {
                    (lo, hi) = (lo.min(r.off), hi.max(r.off + r.size));
                }
            }
            new.clear();
            new.extend_from_slice(&cur[lo..hi]);
            match net.drivers.as_slice() {
                [d] if self.drivers[*d as usize].full && net.kind == 0 => {
                    new.copy_from_slice(&self.drivers[*d as usize].val[lo..hi])
                }
                _ => {
                    // Only the drivers of these bytes are looked at. For each byte, the
                    // driver that has it so far: the first one made wins when not resolved.
                    owner.clear();
                    owner.resize(hi - lo, NONE);
                    let from = net.cover.partition_point(|c| c.0 + net.widest <= lo);
                    for &(from, to, d) in net.cover[from..].iter().take_while(|c| c.0 < hi) {
                        let drv = &self.drivers[d as usize];
                        if drv.quiet {
                            continue;
                        }
                        for b in from.max(lo)..to.min(hi) {
                            let (v, i) = (drv.val[b - drv.base], b - lo);
                            if owner[i] == NONE {
                                new[i] = v;
                            } else if net.resolved || net.logic.get(b) == Some(&true) {
                                new[i] = RESOLVE[new[i] as usize * 9 + v as usize];
                            } else if d < owner[i] {
                                new[i] = v;
                            }
                            owner[i] = owner[i].min(d);
                        }
                    }
                    if net.kind == 1 && net.resolved {
                        // A `bus` of std_logic that nothing drives is 'Z'.
                        for (v, _) in new
                            .iter_mut()
                            .zip(owner.iter())
                            .filter(|(_, o)| **o == NONE)
                        {
                            *v = 4;
                        }
                    }
                }
            }
            if !net.user.is_empty() {
                self.user_resolve(i, lo, hi, new);
            }
            for (off, bytes) in &net.forced {
                let (from, to) = (lo.max(*off), hi.min(off + bytes.len()));
                if from < to {
                    new[from - lo..to - lo].copy_from_slice(&bytes[from - off..to - off]);
                }
            }
            self.nets[i].dirty = false;
            if !self.nets[i].tracks.is_empty() {
                self.tracked(i, lo, hi, stamp, false);
            }
            if same(new, &cur[lo..hi]) {
                return;
            }
            // `prev` equals `cur` except where the last event changed it: bring that part up to date first.
            let (slo, shi) = self.nets[i].stale;
            prev[slo..shi].copy_from_slice(&cur[slo..shi]);
            prev[lo..hi].copy_from_slice(&cur[lo..hi]);
            cur[lo..hi].copy_from_slice(new);
            self.nets[i].stale = (lo, hi);
            self.nets[i].stamp = stamp;
            if !self.nets[i].tracks.is_empty() {
                self.tracked(i, lo, hi, stamp, true);
            }
            self.hit |= self.nets[i].watch;
            self.dump(i, false);
            for &w in &self.nets[i].waits {
                let wait = &self.waits[w as usize];
                let proc = &mut self.procs[wait.proc as usize];
                let changed = |&(n, off, len): &(u32, u32, u32)| {
                    let r = off as usize..(off + len) as usize;
                    if n as usize != i
                        || r.start >= hi
                        || lo >= r.end
                        || same(&cur[r.clone()], &prev[r])
                    {
                        return false;
                    }
                    // An edge as Verilog defines it (0 to anything, anything to 1 for `posedge`): VHDL's
                    // rising_edge is narrower, and a process woken for nothing does nothing.
                    match wait
                        .edges
                        .iter()
                        .find(|e| len == 1 && e.0 == n && e.1 == off)
                    {
                        Some(&(_, _, rising)) => {
                            let (new, old, to) = (
                                x01(cur[off as usize]),
                                x01(prev[off as usize]),
                                rising as u8,
                            );
                            new == to && old != to || old == 1 - to && new != old
                        }
                        None => true,
                    }
                };
                if proc.waiting == w && !proc.queued && wait.sens.iter().any(changed) {
                    proc.queued = true;
                    self.runnable.push(wait.proc);
                }
            }
        }
    }

    /// Runs the processes that were woken, then those that their blocking assignments of
    /// Verilog wake, each round a cycle of its own: all that before any nonblocking
    /// assignment or signal assignment takes effect.
    fn run_procs(&mut self) {
        for round in 0.. {
            if round > 0 {
                self.cycle += 1;
            }
            if round > 10_000 {
                self.transcript(&format!(
                    "** Error: iteration limit 10000 reached at time {}.",
                    fmt_time(self.now)
                ));
                self.errors += 1;
                self.finished = true;
            }
            self.run_round();
            if self.runnable.is_empty() || self.finished {
                break;
            }
        }
    }

    fn run_round(&mut self) {
        let mut batch = std::mem::take(&mut self.runnable);
        if self.vl_scale.0 != 0 {
            batch.sort_by_key(|&p| !self.procs[p as usize].first);
        }
        for &p in &batch {
            let proc = &mut self.procs[p as usize];
            proc.queued = false;
            proc.waiting = NONE;
            self.cur_proc = p;
            let (func, state) = (proc.func, proc.state);
            // SAFETY: `func` is a finalized process function of this signature.
            let next =
                unsafe { std::mem::transmute::<usize, extern "C" fn(i64) -> i64>(func)(state) };
            let proc = &mut self.procs[p as usize];
            proc.state = next;
            proc.timed_out = false;
            if self.finished {
                break;
            }
        }
        // The buffer is kept for the next round, with the processes woken meanwhile.
        batch.clear();
        batch.append(&mut self.runnable);
        self.runnable = batch;
    }

    pub fn transcript(&self, text: &str) {
        // A line that `$write` left open ends here.
        let open = std::mem::take(&mut *self.line.borrow_mut());
        if !open.is_empty() {
            crate::out!("# {open}");
        }
        for line in text.lines() {
            crate::out!("# {line}");
        }
    }

    fn fatal(&mut self, text: &str) -> ! {
        let process = self
            .procs
            .get(self.cur_proc as usize)
            .map_or("(elaboration)", |p| p.path.as_str());
        self.transcript(&format!(
            "** Fatal: {text}\n   Time: {}  Process: {process}",
            fmt_time(self.now)
        ));
        self.end(3)
    }

    /// Ends the simulation after an error that the design cannot go on from. In the window
    /// it stops here for good and the design stays to be looked at: the session gets the
    /// hand back as at the end, and this thread never goes on. Otherwise the process ends
    /// with `code`, after the waveforms of `-wlf` are saved.
    fn end(&mut self, code: i32) -> ! {
        if let Some(w) = &mut self.vcd {
            let _ = w.flush();
        }
        self.errors += 1;
        self.finished = true;
        if SINK.lock().unwrap().is_some()
            && let Some((stopped, _)) = &self.gate
        {
            let _ = stopped.send(Stop::Done(false));
            loop {
                std::thread::park();
            }
        }
        if let (Some(store), Some(file)) = (&self.waves, &self.wlf) {
            store.set_now(self.now);
            if let Err(e) = store.save(file) {
                self.transcript(&format!(
                    "** Error: waveforms not saved: {}: {e}",
                    file.display()
                ));
            }
        }
        std::process::exit(code)
    }
}

// The std_logic_1164 tables, indexed by `left * 9 + right`.
const fn table(rows: &[u8; 89]) -> [u8; 81] {
    let mut out = [0u8; 81];
    let (mut i, mut o) = (0, 0);
    while i < rows.len() {
        let c = rows[i];
        i += 1;
        if c == b' ' {
            continue;
        }
        let mut pos = 0;
        while b"UX01ZWLH-"[pos] != c {
            pos += 1;
        }
        out[o] = pos as u8;
        o += 1;
    }
    out
}

const fn negate(t: [u8; 81]) -> [u8; 81] {
    let mut out = [0u8; 81];
    let mut i = 0;
    while i < 81 {
        out[i] = NOT[t[i] as usize];
        i += 1;
    }
    out
}

pub static NOT: [u8; 9] = [0, 1, 3, 2, 1, 1, 3, 2, 1];
static RESOLVE: [u8; 81] = table(
    b"UUUUUUUUU UXXXXXXXX UX0X0000X UXX11111X UX01ZWLHX UX01WWWWX UX01LWLWX UX01HWWHX UXXXXXXXX",
);
pub static AND: [u8; 81] = table(
    b"UU0UUU0UU UX0XXX0XX 000000000 UX01XX01X UX0XXX0XX UX0XXX0XX 000000000 UX01XX01X UX0XXX0XX",
);
pub static OR: [u8; 81] = table(
    b"UUU1UUU1U UXX1XXX1X UX01XX01X 111111111 UXX1XXX1X UXX1XXX1X UX01XX01X 111111111 UXX1XXX1X",
);
pub static XOR: [u8; 81] = table(
    b"UUUUUUUUU UXXXXXXXX UX01XX01X UX10XX10X UXXXXXXXX UXXXXXXXX UX01XX01X UX10XX10X UXXXXXXXX",
);
pub static NAND: [u8; 81] = negate(AND);
pub static NOR: [u8; 81] = negate(OR);
pub static XNOR: [u8; 81] = negate(XOR);

/// A table for `bit` and `boolean` (0 and 1), laid out as the std_ulogic ones are.
const fn bits(of: [u8; 4]) -> [u8; 81] {
    let mut out = [0u8; 81];
    out[0] = of[0];
    out[1] = of[1];
    out[9] = of[2];
    out[10] = of[3];
    out
}

/// `and`, `or`, `xor`, `nand`, `nor`, `xnor` of two bits.
pub static BIT_LOGIC: [[u8; 81]; 6] = [
    bits([0, 0, 0, 1]),
    bits([0, 1, 1, 1]),
    bits([0, 1, 1, 0]),
    bits([1, 1, 1, 0]),
    bits([1, 0, 0, 0]),
    bits([1, 0, 0, 1]),
];

/// `?=` of two std_ulogic values, as std_logic_1164 gives it.
static MATCH: [u8; 81] = table(
    b"UUUUUUUU1 UXXXXXXX1 UX10XX101 UX01XX011 UXXXXXXX1 UXXXXXXX1 UX10XX101 UX01XX011 111111111",
);

// Helpers called by compiled code. Every argument and result is an i64.

/// Schedules a `null` transaction on a driver: it stops driving its signal, `delay` from
/// now. `flags` as for `rt_assign`.
/// shortcut: the whole driver, and what was scheduled later is dropped; add the elements
/// of a composite one by one and the pulse rejection of inertial delay when a design needs them.
pub extern "C" fn rt_disconnect(drv: i64, delay: i64, flags: i64) -> i64 {
    let k = k();
    let at = k.now + delay.max(0) as u64;
    let d = &mut k.drivers[drv as usize];
    if flags & 2 == 0 {
        d.pending.retain(|p| p.0 < at);
    }
    if delay <= 0 {
        k.delta_q.push((drv as u32, NONE, 0));
    } else {
        d.pending.push_back((at, NONE, vec![]));
        k.seq += 1;
        k.timed.push(Reverse((at, k.seq, Ev::Drv(drv as u32))));
    }
    0
}

/// Schedules `len` bytes at `src` on a driver. `flags`: 1 transport, 2 keep
/// the transactions already scheduled (a later element of one waveform).
pub extern "C" fn rt_assign(drv: i64, off: i64, src: i64, len: i64, delay: i64, flags: i64) -> i64 {
    let k = k();
    if delay < 0 {
        k.fatal("(vsim-3432) the delay of a signal assignment is negative");
    }
    let at = k.now + delay as u64;
    let d = &mut k.drivers[drv as usize];
    // SAFETY: compiled code passes a buffer of `len` bytes.
    let value = unsafe { bytes(src, len) };
    if flags & 2 == 0 && !d.pending.is_empty() {
        // shortcut: a pending transaction that overlaps the assigned bytes is dropped whole;
        // upgrade with per-element waveforms when a design depends on it.
        let overlaps = |p: &(u64, u32, Vec<u8>)| {
            // A `null` transaction is one on the whole driver.
            p.1 == NONE || (p.1 as i64) < off + len && off < p.1 as i64 + p.2.len() as i64
        };
        d.pending.retain(|p| !overlaps(p) || p.0 < at);
        if flags & 1 == 0 {
            // Inertial: the earlier transactions are rejected, but for those that come last
            // and already give the new value (LRM 10.5.2.2).
            let mut run = true;
            for i in (0..d.pending.len()).rev() {
                let p = &d.pending[i];
                if !overlaps(p) {
                    continue;
                }
                run &= p.1 as i64 == off && p.2 == value;
                if !run {
                    d.pending.remove(i);
                }
            }
        }
    }
    let r = off as usize - d.base..(off + len) as usize - d.base;
    if delay <= 0
        && d.pending.is_empty()
        && !d.quiet
        && same(&d.val[r.clone()], value)
        && same(&d.next[r.clone()], value)
        // Unless an attribute of the signal counts its transactions.
        && k.nets[d.net as usize].tracks.is_empty()
    {
        // The driver already has this value and nothing is on its way: no event can come of it.
        // shortcut: the delta cycle such a transaction would cause alone is skipped, so iteration
        // counts can be lower than ModelSim's; schedule an empty delta here if a script depends on them.
        return 0;
    }
    if delay <= 0 {
        d.next[r].copy_from_slice(value);
        k.delta_q.push((drv as u32, off as u32, len as u32));
    } else {
        // In the order of their times: with `flags` 2, an earlier one may come later.
        let before = d.pending.partition_point(|p| p.0 <= at);
        d.pending.insert(before, (at, off as u32, value.to_vec()));
        k.seq += 1;
        k.timed.push(Reverse((at, k.seq, Ev::Drv(drv as u32))));
    }
    0
}

/// Suspends the running process. `timeout`: -1 none, -2 keep the deadline
/// of the wait being resumed (its condition was false).
pub extern "C" fn rt_wait(wait: i64, timeout: i64) -> i64 {
    let k = k();
    let p = k.cur_proc;
    let proc = &mut k.procs[p as usize];
    proc.waiting = wait as u32;
    if timeout != -2 {
        proc.token += 1;
        if timeout >= 0 {
            k.seq += 1;
            k.timed.push(Reverse((
                k.now + timeout as u64,
                k.seq,
                Ev::Proc(p, proc.token),
            )));
        }
    }
    0
}

pub extern "C" fn rt_timed_out() -> i64 {
    let k = k();
    k.procs[k.cur_proc as usize].timed_out as i64
}

/// The attributes of a signal that need its history. `what`: 0 the address of 'last_value,
/// 1 'last_event, 2 'last_active, 3 'active, 4 'stable(t), 5 'quiet(t).
pub extern "C" fn rt_track(track: i64, what: i64, t: i64) -> i64 {
    let k = k();
    let track = &k.tracks[track as usize];
    let since = |at: u64| match at {
        u64::MAX => i64::MAX,
        at => (k.now - at) as i64,
    };
    // Nothing happened for `t`; with no `t`, nothing in this cycle.
    let calm = |(at, cycle): (u64, u64)| match t {
        0 => cycle != k.cycle,
        _ => since(at) >= t,
    };
    match what {
        0 => track.last_value.as_ptr() as i64,
        1 => since(track.event.0),
        2 => since(track.active.0),
        3 => (track.active.1 == k.cycle) as i64,
        4 => calm(track.event) as i64,
        _ => calm(track.active) as i64,
    }
}

/// Gives its value to an implicit signal of one byte, in the current cycle.
pub extern "C" fn rt_imply(drv: i64, value: i64) -> i64 {
    let k = k();
    let net = k.drivers[drv as usize].net as usize;
    if k.drivers[drv as usize].val.is_empty() {
        // Before the first cycle: its initial value.
        k.net_bytes(net).0[0] = value as u8;
        return 0;
    }
    k.drivers[drv as usize].val[0] = value as u8;
    k.nets[net].touched = (0, 1);
    k.settle(net, k.cycle);
    0
}

/// S'driving_value: the address of the value that a driver has for the byte `off` of its net.
pub extern "C" fn rt_driving(drv: i64, off: i64) -> i64 {
    let d = &k().drivers[drv as usize];
    d.val[off as usize - d.base..].as_ptr() as i64
}

pub extern "C" fn rt_event(net: i64, off: i64, len: i64) -> i64 {
    let k = k();
    let (cur, prev) = k.net_bytes(net as usize);
    let r = off as usize..(off + len) as usize;
    (k.nets[net as usize].stamp == k.cycle && cur[r.clone()] != prev[r]) as i64
}

/// A std_ulogic as 0, 1, or 2 for the other values.
fn x01(b: u8) -> u8 {
    match b {
        2 | 6 => 0,
        3 | 7 => 1,
        _ => 2,
    }
}

/// `rising_edge` (`rising` 1) or `falling_edge` (0) of a std_ulogic.
/// `rising`: 1 for a rising edge, and 2 more when the signal is a bit, not a std_ulogic.
pub extern "C" fn rt_edge(net: i64, off: i64, rising: i64) -> i64 {
    let k = k();
    let (cur, prev) = k.net_bytes(net as usize);
    let level = |b: u8| if rising & 2 != 0 { b } else { x01(b) } as i64;
    let (new, old) = (level(cur[off as usize]), level(prev[off as usize]));
    let rising = rising & 1;
    (k.nets[net as usize].stamp == k.cycle && new == rising && old == 1 - rising) as i64
}

pub extern "C" fn rt_now() -> i64 {
    k().now as i64
}

pub extern "C" fn rt_finish() -> i64 {
    let k = k();
    k.transcript(&format!(
        "** Note: finish called\n   Time: {}  Process: {}",
        fmt_time(k.now),
        k.procs[k.cur_proc as usize].path
    ));
    k.finished = true;
    0
}

pub extern "C" fn rt_msg_str(p: i64, len: i64) -> i64 {
    // SAFETY: compiled code passes a buffer of `len` bytes.
    k().msg
        .extend(unsafe { bytes(p, len) }.iter().map(|&b| b as char));
    0
}

/// Where the message under construction ends, for `rt_msg_take`.
pub extern "C" fn rt_msg_mark() -> i64 {
    k().msg.len() as i64
}

/// Takes what was appended to the message since `mark` as a string of its own: its bounds
/// (1 and the length) go to `slot`, its characters to memory of the statement.
pub extern "C" fn rt_msg_take(mark: i64, slot: i64) -> i64 {
    let text: Vec<u8> = k()
        .msg
        .split_off(mark as usize)
        .chars()
        .map(|c| c as u8)
        .collect();
    let at = rt_tmp(text.len() as i64);
    // SAFETY: `rt_tmp` gave at least `text.len()` bytes, and compiled code a 16 byte slot.
    unsafe {
        std::ptr::copy_nonoverlapping(text.as_ptr(), at as *mut u8, text.len());
        *(slot as *mut [i64; 2]) = [1, text.len() as i64];
    }
    at
}

/// `justify` of textio: pads what was appended since `mark` to `field` characters, on
/// the left when `side` is 0 (`right`).
pub extern "C" fn rt_msg_justify(mark: i64, side: i64, field: i64) -> i64 {
    let msg = &mut k().msg;
    let pad = " ".repeat((field as usize).saturating_sub(msg[mark as usize..].chars().count()));
    match side {
        0 => msg.insert_str(mark as usize, &pad),
        _ => msg.push_str(&pad),
    }
    0
}

pub extern "C" fn rt_msg_int(v: i64) -> i64 {
    k().msg.push_str(&v.to_string());
    0
}

pub extern "C" fn rt_msg_time(v: i64) -> i64 {
    // A time of a design may be negative, the kernel's never is.
    let sign = if v < 0 { "-" } else { "" };
    k().msg
        .push_str(&format!("{sign}{}", fmt_time(v.unsigned_abs())));
    0
}

pub extern "C" fn rt_msg_enum(v: i64, table: i64) -> i64 {
    let k = k();
    let name = k.enums[table as usize]
        .get(v as usize)
        .cloned()
        .unwrap_or_default();
    k.msg.push_str(&name);
    0
}

/// `new`: `size` zeroed bytes that last until `rt_free`, with their size kept in front.
pub extern "C" fn rt_new(size: i64) -> i64 {
    let words = (size.max(0) as usize).div_ceil(8) + 1;
    let block = Box::leak(vec![0i64; words].into_boxed_slice());
    block[0] = words as i64;
    // SAFETY: the block has at least two words.
    unsafe { block.as_mut_ptr().add(1) as i64 }
}

/// `deallocate`: gives back what `rt_new` returned; nothing for `null`.
pub extern "C" fn rt_free(block: i64) -> i64 {
    if block != 0 {
        // SAFETY: `block` came from `rt_new`, which left the length of the boxed slice
        // in the word before it, and compiled code clears the only variable it frees it by.
        unsafe {
            let start = (block as *mut i64).sub(1);
            drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                start,
                *start as usize,
            )));
        }
    }
    0
}

/// The address an access value holds, checked: `null` points to nothing.
pub extern "C" fn rt_deref(block: i64, loc: i64) -> i64 {
    if block == 0 {
        let k = k();
        let loc = k.locs[loc as usize].clone();
        k.fatal(&format!("a null access value is dereferenced at {loc}"));
    }
    block
}

/// The length of the array of open bounds in `block`. One allocated with a descending
/// range has its length negated: `flag` is told so.
pub extern "C" fn rt_open_len(block: i64, flag: i64) -> i64 {
    // SAFETY: `block` is what `rt_new` gave, 16 bytes of bounds first; `flag` is 8 bytes.
    unsafe {
        let len = *((block + 8) as *const i64);
        *(flag as *mut i64) = (len < 0) as i64;
        len.abs()
    }
}

/// Before a slice or the range of what an access value points to is taken:
/// stops when the array was allocated with a descending range (see `Fx::deref`).
pub extern "C" fn rt_counted_up(flag: i64, loc: i64) -> i64 {
    // SAFETY: `flag` is the 8 bytes that `rt_open_len` wrote.
    if unsafe { *(flag as *const i64) } != 0 {
        let k = k();
        let loc = k.locs[loc as usize].clone();
        k.fatal(&format!(
            "a slice or the range of an array allocated with a descending range at {loc}: not supported yet"
        ));
    }
    0
}

/// The index `v` of what an access value points to, as the index of the same element in the
/// ascending range the array is kept with: the mirror of `v` when it was allocated with
/// a descending range. Also turns a bound of that range into the true one.
pub extern "C" fn rt_mirror(flag: i64, bounds: i64, v: i64) -> i64 {
    // SAFETY: `flag` is the 8 bytes that `rt_open_len` wrote, `bounds` the left bound and
    // the length of the array.
    let (down, low, len) = unsafe {
        let b = bounds as *const i64;
        (*(flag as *const i64) != 0, *b, *b.add(1))
    };
    if down { 2 * low + len - 1 - v } else { v }
}

/// The value of a number as text: an integer (`kind` -1), the bits of a real (-2), a time
/// in femtoseconds (-3).
fn number(text: &str, kind: i64) -> Option<i64> {
    let plain = text.replace('_', "");
    match kind {
        -1 => plain.parse::<i64>().ok(),
        -2 => plain.parse::<f64>().ok().map(|v| v.to_bits() as i64),
        _ => plain.split_once(char::is_whitespace).and_then(|(n, unit)| {
            let fs = match unit.trim().to_lowercase().as_str() {
                "fs" => 1.0,
                "ps" => 1e3,
                "ns" => 1e6,
                "us" => 1e9,
                "ms" => 1e12,
                "sec" => 1e15,
                "min" => 6e16,
                "hr" => 3.6e18,
                _ => return None,
            };
            Some((n.parse::<f64>().ok()? * fs).round() as i64)
        }),
    }
}

/// `T'value(text)`: an integer (`kind` -1), the bits of a real (-2), a time (-3), or the
/// position of a literal of the enumeration `kind`.
pub extern "C" fn rt_value(p: i64, len: i64, kind: i64, loc: i64) -> i64 {
    // SAFETY: compiled code passes a buffer of `len` bytes.
    let text: String = unsafe { bytes(p, len) }
        .iter()
        .map(|b| *b as char)
        .collect();
    let text = text.trim();
    let value = match kind {
        -3..=-1 => number(text, kind),
        _ => (k().enums[kind as usize].iter())
            .position(|l| match l.starts_with('\'') {
                true => l == text,
                false => l.eq_ignore_ascii_case(text),
            })
            .map(|at| at as i64),
    };
    value.unwrap_or_else(|| {
        let k = k();
        let loc = k.locs[loc as usize].clone();
        k.fatal(&format!(
            "'value: \"{text}\" is not a value of the type at {loc}"
        ))
    })
}

/// A real with `digits` digits after the point, as `to_string(value, digits)`.
pub extern "C" fn rt_msg_real_digits(v: i64, digits: i64) -> i64 {
    if digits <= 0 {
        return rt_msg_real(v);
    }
    let x = f64::from_bits(v as u64);
    k().msg.push_str(&format!("{x:.0$}", digits as usize));
    0
}

/// A time in a unit given in femtoseconds, as `to_string(value, unit)`.
pub extern "C" fn rt_msg_time_unit(v: i64, unit: i64) -> i64 {
    let name = match unit {
        1 => "fs",
        1_000 => "ps",
        1_000_000 => "ns",
        1_000_000_000 => "us",
        1_000_000_000_000 => "ms",
        1_000_000_000_000_000 => "sec",
        60_000_000_000_000_000 => "min",
        _ => "hr",
    };
    k().msg
        .push_str(&format!("{} {name}", v as f64 / unit.max(1) as f64));
    0
}

/// `to_01` of numeric_std: the levels as '0' and '1', or all `xmap` if one is not a level.
pub extern "C" fn rt_to_01(out: i64, p: i64, len: i64, xmap: i64) -> i64 {
    // SAFETY: compiled code passes two buffers of `len` bytes.
    let (out, v) = unsafe { (bytes_mut(out, len), bytes(p, len)) };
    if v.iter().all(|b| matches!(b, 2 | 3 | 6 | 7)) {
        out.iter_mut().zip(v).for_each(|(o, b)| *o = 2 + b % 2);
    } else {
        out.fill(xmap as u8);
    }
    0
}

/// `is_x`: whether one of the std_ulogic values is 'U', 'X', 'Z', 'W' or '-'.
pub extern "C" fn rt_is_x(p: i64, len: i64) -> i64 {
    // SAFETY: compiled code passes a buffer of `len` bytes.
    unsafe { bytes(p, len) }
        .iter()
        .any(|b| !matches!(b, 2 | 3 | 6 | 7)) as i64
}

/// `maximum` or `minimum` of an array of scalars of `size` bytes (1 or 8; `real` says
/// the 8 bytes are a floating point number). Of no element: the lowest or highest value.
pub extern "C" fn rt_extreme(p: i64, len: i64, size: i64, real: i64, larger: i64) -> i64 {
    // SAFETY: compiled code passes a buffer of `len` bytes.
    let all = unsafe { bytes(p, len) }.chunks_exact(size as usize);
    let values = all.map(|c| match c {
        [b] => *b as i64,
        _ => i64::from_le_bytes(c.try_into().unwrap()),
    });
    let key = |v: &i64| match real {
        0 => *v as f64,
        _ => f64::from_bits(*v as u64),
    };
    let by = |a: &i64, b: &i64| match real {
        0 => a.cmp(b),
        _ => key(a).total_cmp(&key(b)),
    };
    let found = if larger != 0 {
        values.max_by(by)
    } else {
        values.min_by(by)
    };
    found.unwrap_or(match (larger != 0, size) {
        (true, 8) => i64::MIN,
        (false, 8) => i64::MAX,
        (true, _) => 0,
        (false, _) => 255,
    })
}

/// `find_leftmost` and `find_rightmost` of numeric_std: the index of the first element from
/// that side that matches `y`, -1 if none does.
pub extern "C" fn rt_find(p: i64, len: i64, y: i64, left: i64, down: i64, rightmost: i64) -> i64 {
    // SAFETY: compiled code passes a buffer of `len` bytes.
    let v = unsafe { bytes(p, len) };
    let hit = |b: &u8| MATCH[*b as usize * 9 + y as usize] == 3;
    let at = match rightmost {
        0 => v.iter().position(hit),
        _ => v.iter().rposition(hit),
    };
    match (at, down) {
        (None, _) => -1,
        (Some(i), 0) => left + i as i64,
        (Some(i), _) => left - i as i64,
    }
}

/// A std_ulogic vector, as `to_string` (`hex` 0), `to_hstring` (1) or `to_ostring` (2).
pub extern "C" fn rt_msg_vec(p: i64, len: i64, hex: i64) -> i64 {
    // SAFETY: compiled code passes a buffer of `len` bytes.
    let v = unsafe { bytes(p, len) };
    let bit = |b: &u8| b"UX01ZWLH-"[*b as usize % 9] as char;
    if hex == 0 {
        k().msg.extend(v.iter().map(bit));
        return 0;
    }
    let per = if hex == 1 { 4 } else { 3 };
    let mut padded = vec![2u8; (per - v.len() % per) % per];
    padded.extend_from_slice(v);
    for nibble in padded.chunks(per) {
        let c = match decode(nibble, false) {
            Some(n) => char::from_digit(n as u32, 16).unwrap().to_ascii_uppercase(),
            // As the package: a digit of nothing but `Z` is `Z`.
            None if nibble.iter().all(|b| *b == 4) => 'Z',
            None => 'X',
        };
        k().msg.push(c);
    }
    0
}

/// Reports the message built by the `rt_msg_*` calls. An empty message is an assertion's default.
pub extern "C" fn rt_report(severity: i64, loc: i64) -> i64 {
    let k = k();
    let mut msg = std::mem::take(&mut k.msg);
    if msg.is_empty() {
        msg.push_str("Assertion violation.");
    }
    let name = ["Note", "Warning", "Error", "Failure"][severity.clamp(0, 3) as usize];
    let path = k
        .procs
        .get(k.cur_proc as usize)
        .map_or("(elaboration)", |p| p.path.as_str());
    k.transcript(&format!(
        "** {name}: {msg}\n   Time: {}  Iteration: {}  Process: {path} File: {}",
        fmt_time(k.now),
        k.delta,
        k.locs[loc as usize]
    ));
    if severity >= 2 {
        k.errors += 1;
    }
    if severity >= 3 {
        k.finished = true;
    }
    0
}

/// Checks a computed element position and returns it.
pub extern "C" fn rt_index(pos: i64, len: i64, loc: i64) -> i64 {
    if pos < 0 || pos >= len {
        let k = k();
        let loc = k.locs[loc as usize].clone();
        k.fatal(&format!("index out of range at {loc}"));
    }
    pos
}

/// A value outside of the range of its subtype stops the simulation.
pub extern "C" fn rt_range(v: i64, left: i64, right: i64, loc: i64) -> i64 {
    let k = k();
    let loc = k.locs[loc as usize].clone();
    let way = if left > right { "downto" } else { "to" };
    k.fatal(&format!(
        "(vsim-3421) Value {v} is out of range {left} {way} {right} at {loc}"
    ));
}

/// The same for a real number: the three are the bits of an `f64`.
pub extern "C" fn rt_real_range(v: i64, left: i64, right: i64, loc: i64) -> i64 {
    let [x, l, r] = [v, left, right].map(|b| f64::from_bits(b as u64));
    if x < l.min(r) || x > l.max(r) {
        let k = k();
        let loc = k.locs[loc as usize].clone();
        let way = if l > r { "downto" } else { "to" };
        k.fatal(&format!(
            "(vsim-3421) Value {x:e} is out of range {l:e} {way} {r:e} at {loc}"
        ));
    }
    0
}

/// Memory for a value that must outlive the statement (a parameter of a procedure that
/// waits): `cell` holds the address and the size of what this call site was given last,
/// which is given again when it is large enough.
pub extern "C" fn rt_keep(cell: i64, bytes: i64) -> i64 {
    // SAFETY: `cell` is 16 bytes that the compiler set aside, zeroed, for this call site.
    let cell = unsafe { &mut *(cell as *mut [i64; 2]) };
    if cell[1] < bytes.max(1) {
        let size = (bytes.max(1) as usize).next_multiple_of(8);
        cell[0] = Box::leak(vec![0u8; size].into_boxed_slice()).as_mut_ptr() as i64;
        cell[1] = size as i64;
    }
    cell[0]
}

/// Memory that the code asked for a value whose size it computed, zeroed; `rt_tmp_free`
/// gives it all back.
pub extern "C" fn rt_tmp(bytes: i64) -> i64 {
    let k = k();
    let bytes = (bytes.max(1) as usize).next_multiple_of(8);
    if k.tmp
        .last()
        .is_none_or(|last| last.len() - k.tmp_used < bytes)
    {
        k.tmp.push(vec![0; bytes.max(1 << 16)].into_boxed_slice());
        k.tmp_used = 0;
    }
    let at = &mut k.tmp.last_mut().unwrap()[k.tmp_used..k.tmp_used + bytes];
    at.fill(0);
    k.tmp_used += bytes;
    at.as_mut_ptr() as i64
}

pub extern "C" fn rt_tmp_free() -> i64 {
    let k = k();
    // The largest is kept for the next statement.
    let last = k.tmp.len().saturating_sub(1);
    k.tmp.drain(..last);
    k.tmp_used = 0;
    0
}

/// Checks a slice whose bounds the code computed: its position and length in an array of
/// `len` elements. Gives its length, 0 for a null range.
pub extern "C" fn rt_slice(pos: i64, slen: i64, len: i64, loc: i64) -> i64 {
    if slen > 0 && (pos < 0 || pos + slen > len) {
        let k = k();
        let loc = k.locs[loc as usize].clone();
        k.fatal(&format!("slice out of range at {loc}"));
    }
    slen.max(0)
}

pub extern "C" fn rt_same_size(a: i64, b: i64, loc: i64) -> i64 {
    if a != b {
        let k = k();
        let loc = k.locs[loc as usize].clone();
        k.fatal(&format!("value of the wrong length at {loc}"));
    }
    0
}

pub extern "C" fn rt_nonzero(v: i64, loc: i64) -> i64 {
    if v == 0 {
        let k = k();
        let loc = k.locs[loc as usize].clone();
        k.fatal(&format!("division by zero at {loc}"));
    }
    v
}

/// Before a call of a subprogram compiled apart: keeps the memory of the call under way.
pub extern "C" fn rt_push(frame: i64, loc: i64, chain: i64) -> i64 {
    let k = k();
    k.calls.push((loc as u32, chain as u32));
    let here = &frame as *const i64 as usize;
    if k.saved.is_empty() {
        k.stack_base = here;
    }
    // shortcut: a fixed part of the smallest stack a simulation runs on (8 MB); measure
    // the thread's real stack when a design needs deeper recursion.
    if k.stack_base.abs_diff(here) > 4 << 20 {
        let loc = k.locs[loc as usize].clone();
        k.fatal(&format!("recursion too deep at {loc}"));
    }
    for i in 0..k.frames[frame as usize].len() {
        let (at, len) = k.frames[frame as usize][i];
        // SAFETY: a frame lists memory of the arena, which lives as long as the kernel.
        k.saved
            .extend_from_slice(unsafe { std::slice::from_raw_parts(at as *const u8, len) });
    }
    0
}

/// After the call: the memory of the call under way is as it was.
pub extern "C" fn rt_pop(frame: i64) -> i64 {
    let k = k();
    k.calls.pop();
    let total: usize = k.frames[frame as usize].iter().map(|f| f.1).sum();
    let mut from = k.saved.len() - total;
    for &(at, len) in &k.frames[frame as usize] {
        // SAFETY: as in `rt_push`, which saved these bytes.
        unsafe { std::ptr::copy_nonoverlapping(k.saved[from..].as_ptr(), at as *mut u8, len) };
        from += len;
    }
    k.saved.truncate(k.saved.len() - total);
    0
}

pub extern "C" fn rt_copy(dst: i64, src: i64, len: i64) -> i64 {
    // SAFETY: compiled code passes two buffers of `len` bytes; they may be the same object.
    unsafe { std::ptr::copy(src as *const u8, dst as *mut u8, len as usize) };
    0
}

pub extern "C" fn rt_mem_eq(a: i64, b: i64, len: i64) -> i64 {
    // SAFETY: compiled code passes two buffers of `len` bytes.
    unsafe { (bytes(a, len) == bytes(b, len)) as i64 }
}

/// The result of a function whose `return`s give different lengths: the one kept apart
/// when it ran, else the usual one, whose bounds are then written to `slot`.
pub extern "C" fn rt_result(pointer: i64, usual: i64, left: i64, len: i64, slot: i64) -> i64 {
    // SAFETY: compiled code passes an 8 byte slot and a 16 byte one.
    unsafe {
        let kept = std::ptr::replace(pointer as *mut i64, 0);
        if kept != 0 {
            return kept;
        }
        *(slot as *mut [i64; 2]) = [left, len];
    }
    usual
}

pub extern "C" fn rt_arr_eq(a: i64, alen: i64, b: i64, blen: i64) -> i64 {
    // SAFETY: compiled code passes two buffers of these lengths.
    unsafe { (bytes(a, alen) == bytes(b, blen)) as i64 }
}

pub extern "C" fn rt_fill(dst: i64, value: i64, len: i64) -> i64 {
    // SAFETY: compiled code passes a buffer of `len` bytes.
    unsafe { std::ptr::write_bytes(dst as *mut u8, value as u8, len.max(0) as usize) };
    0
}

/// Fills `len` bytes at `dst` with copies of the `size` bytes at `src`.
pub extern "C" fn rt_repeat(dst: i64, src: i64, size: i64, len: i64) -> i64 {
    // SAFETY: compiled code passes a buffer of `len` bytes and one of `size` bytes.
    let (out, one) = unsafe {
        let out = std::slice::from_raw_parts_mut(dst as *mut u8, len.max(0) as usize);
        (out, bytes(src, size))
    };
    out.chunks_mut(one.len().max(1))
        .for_each(|c| c.copy_from_slice(&one[..c.len()]));
    0
}

/// The elements of a vector combined with the operator of `table`, from `start`.
pub extern "C" fn rt_vec_reduce(table: i64, src: i64, len: i64, start: i64) -> i64 {
    // SAFETY: compiled code passes an 81 byte table and a buffer of `len` bytes.
    let (t, v) = unsafe { (bytes(table, 81), bytes(src, len)) };
    let fold = |acc: u8, &b: &u8| t[acc as usize * 9 + b as usize];
    v.iter().fold(start as u8, fold) as i64
}

pub extern "C" fn rt_vec_logic(table: i64, dst: i64, a: i64, b: i64, len: i64) -> i64 {
    // SAFETY: compiled code passes an 81 byte table and three buffers of `len` bytes.
    unsafe {
        let (t, a, b) = (bytes(table, 81), bytes(a, len), bytes(b, len));
        for (i, d) in bytes_mut(dst, len).iter_mut().enumerate() {
            *d = t[a[i] as usize * 9 + b[i] as usize];
        }
    }
    0
}

/// A vector and one element: `v and '1'`.
pub extern "C" fn rt_vec_logic_one(table: i64, dst: i64, a: i64, b: i64, len: i64) -> i64 {
    // SAFETY: compiled code passes an 81 byte table and two buffers of `len` bytes.
    unsafe {
        let (t, a) = (bytes(table, 81), bytes(a, len));
        for (i, d) in bytes_mut(dst, len).iter_mut().enumerate() {
            *d = t[a[i] as usize * 9 + b as usize];
        }
    }
    0
}

/// `not` of a vector of `bit` or `boolean`.
pub extern "C" fn rt_bits_not(dst: i64, a: i64, len: i64) -> i64 {
    // SAFETY: compiled code passes two buffers of `len` bytes.
    unsafe {
        let a = bytes(a, len);
        for (i, d) in bytes_mut(dst, len).iter_mut().enumerate() {
            *d = a[i] ^ 1;
        }
    }
    0
}

/// The shift operators on a vector of one-byte elements. `op`: 0 sll, 1 srl, 2 sla, 3 sra,
/// 4 rol, 5 ror; a negative count shifts the other way. `zero` fills the logical shifts.
/// `mode`: 0 a plain array (`sla` repeats the rightmost element, `sra` the leftmost),
/// 1 unsigned (the arithmetic shifts are the logical ones), 2 signed (`sra` repeats the sign,
/// `sla` fills with zeros).
pub extern "C" fn rt_arr_shift(
    op: i64,
    dst: i64,
    a: i64,
    len: i64,
    n: i64,
    zero: i64,
    mode: i64,
) -> i64 {
    // SAFETY: compiled code passes two buffers of `len` bytes.
    let (dst, a) = unsafe { (bytes_mut(dst, len), bytes(a, len)) };
    if a.is_empty() {
        return 0;
    }
    let len = a.len();
    if op >= 4 {
        // The leftmost element is first: a rotation to the left by `n` reads `n` further.
        let n = (if op == 4 { n } else { -n }).rem_euclid(len as i64) as usize;
        for (i, d) in dst.iter_mut().enumerate() {
            *d = a[(i + n) % len];
        }
        return 0;
    }
    let left = (op % 2 == 0) == (n >= 0);
    let arithmetic = op >= 2 && mode != 1;
    let fill = match (arithmetic, left, mode) {
        (true, true, 0) => a[len - 1],
        (true, false, _) => a[0],
        _ => zero as u8,
    };
    let n = (n.unsigned_abs() as usize).min(len);
    dst.fill(fill);
    if left {
        dst[..len - n].copy_from_slice(&a[n..]);
    } else {
        dst[n..].copy_from_slice(&a[..len - n]);
    }
    0
}

/// The order of two arrays of one-byte elements: element by element from the left, and a
/// prefix comes before what it starts. `op`: 2 < 3 <= 4 > 5 >=, and 10 more for elements
/// that are integers of eight bytes.
pub extern "C" fn rt_arr_cmp(op: i64, a: i64, alen: i64, b: i64, blen: i64) -> i64 {
    // SAFETY: compiled code passes buffers of the given lengths.
    let (a, b) = unsafe { (bytes(a, alen), bytes(b, blen)) };
    let order = match op >= 10 {
        true => {
            let wide = |x: &[u8]| -> Vec<i64> {
                let each = x.as_chunks::<8>().0.iter();
                each.map(|c| i64::from_le_bytes(*c)).collect()
            };
            wide(a).cmp(&wide(b))
        }
        false => a.cmp(b),
    };
    [order.is_lt(), order.is_le(), order.is_gt(), order.is_ge()][(op % 10 - 2).clamp(0, 3) as usize]
        as i64
}

/// `?=` of two std_ulogic vectors of the same length (`negate` for `?/=`).
pub extern "C" fn rt_match(a: i64, b: i64, len: i64, negate: i64) -> i64 {
    // SAFETY: compiled code passes two buffers of `len` bytes.
    let (a, b) = unsafe { (bytes(a, len), bytes(b, len)) };
    let mut all = 3u8;
    for (x, y) in a.iter().zip(b) {
        all = AND[all as usize * 9 + MATCH[*x as usize * 9 + *y as usize] as usize];
    }
    (if negate != 0 { NOT[all as usize] } else { all }) as i64
}

/// The larger of two lengths.
pub extern "C" fn rt_max(a: i64, b: i64) -> i64 {
    a.max(b)
}

/// `?<`, `?<=`, `?>`, `?>=` (`op` 2 to 5) of two std_ulogic values: 'U' if one is, 'X' if one
/// is not a level.
pub extern "C" fn rt_logic_order(op: i64, a: i64, b: i64) -> i64 {
    let level = |v: i64| match v {
        2 | 6 => Some(false),
        3 | 7 => Some(true),
        _ => None,
    };
    match (level(a), level(b)) {
        _ if a == 8 || b == 8 => 1,
        _ if a == 0 || b == 0 => 0,
        (Some(a), Some(b)) => {
            let (a, b) = (a as u8, b as u8);
            2 + [a < b, a <= b, a > b, a >= b][(op - 2) as usize % 4] as i64
        }
        _ => 1,
    }
}

/// The matching operators of numeric_std, on operands as `rt_num_cmp` takes them.
/// `op`: 0 ?= 1 ?/= 2 ?< 3 ?<= 4 ?> 5 ?>=. The result is a std_ulogic.
pub extern "C" fn rt_num_match(
    op: i64,
    a: i64,
    alen: i64,
    akind: i64,
    b: i64,
    blen: i64,
    bkind: i64,
) -> i64 {
    if op >= 2 {
        // An operand that is not a number makes the answer unknown.
        // SAFETY: compiled code passes buffers of the given lengths.
        let (x, y) = unsafe { (operand_big(a, alen, akind), operand_big(b, blen, bkind)) };
        return match (x, y) {
            (Some(x), Some(y)) => 2 + [x < y, x <= y, x > y, x >= y][(op - 2) as usize % 4] as i64,
            _ => 1,
        };
    }
    // Both at the longer length, then element by element: 'U' wins, then 'X'.
    let size = match (akind, bkind) {
        (2, _) => blen,
        (_, 2) => alen,
        _ => alen.max(blen),
    } as usize;
    let widen = |p: i64, len: i64, kind: i64| -> Vec<u8> {
        let mut out = vec![2u8; size];
        if kind == 2 {
            encode(&mut out, p as i128);
            return out;
        }
        // SAFETY: compiled code passes a buffer of `len` bytes for a vector.
        let v = unsafe { bytes(p, len) };
        if kind == 1 && !v.is_empty() {
            out.fill(v[0]);
        }
        let keep = v.len().min(size);
        out[size - keep..].copy_from_slice(&v[v.len() - keep..]);
        out
    };
    let (x, y) = (widen(a, alen, akind), widen(b, blen, bkind));
    let mut all = 3u8;
    for (x, y) in x.iter().zip(&y) {
        match MATCH[*x as usize * 9 + *y as usize] {
            0 => {
                all = 0;
                break;
            }
            1 => all = 1,
            m if all != 1 => all = AND[all as usize * 9 + m as usize],
            _ => {}
        }
    }
    (if op == 1 { NOT[all as usize] } else { all }) as i64
}

pub extern "C" fn rt_vec_not(dst: i64, a: i64, len: i64) -> i64 {
    // SAFETY: compiled code passes two buffers of `len` bytes.
    unsafe {
        let a = bytes(a, len);
        for (i, d) in bytes_mut(dst, len).iter_mut().enumerate() {
            *d = NOT[a[i] as usize];
        }
    }
    0
}

// numeric_std. The leftmost element is the most significant bit. Up to `NARROW` bits the
// arithmetic is done on an i128; wider vectors go through big integers.

/// The widest vector an i128 holds with room for the sign.
const NARROW: i64 = 126;

/// The number a vector holds, or none if a bit is not a level. A number that does not fit
/// (a vector wider than 127 bits with high bits in use) is given as the largest that does.
fn decode(v: &[u8], signed: bool) -> Option<i128> {
    if v.len() > 127 {
        // The bits beyond 127 must repeat the sign, or be zeros.
        let (high, low) = v.split_at(v.len() - 127);
        let fill = if signed { high[0] } else { 2 };
        let level = |b: &u8| matches!(*b, 2 | 3 | 6 | 7);
        if !v.iter().all(level) {
            return None;
        }
        let one = |b: &u8| matches!(*b, 3 | 7);
        let negative = signed && one(&high[0]);
        if high.iter().any(|b| one(b) != one(&fill)) || (signed && one(&low[0]) != negative) {
            return Some(if negative { i128::MIN } else { i128::MAX });
        }
        return decode(low, signed);
    }
    if v.len() <= 64 {
        // Without a branch per bit: '0' and '1' are 2 and 3 (std_ulogic), 6 and 7 ('L', 'H').
        let (mut n, mut bad) = (0u64, 0u8);
        for &b in v {
            bad |= (b & 0xFA) ^ 2;
            n = (n << 1) | (b & 1) as u64;
        }
        if bad != 0 {
            return None;
        }
        let shift = 64 - v.len() as u32;
        return Some(match signed && !v.is_empty() {
            true => ((n << shift) as i64 >> shift) as i128,
            false => n as i128,
        });
    }
    let mut n: i128 = 0;
    for (i, &b) in v.iter().enumerate() {
        let bit = match b {
            2 | 6 => 0,
            3 | 7 => 1,
            _ => return None,
        };
        n = if i == 0 && signed {
            -bit
        } else {
            (n << 1) | bit
        };
    }
    Some(n)
}

fn encode(dst: &mut [u8], n: i128) {
    let len = dst.len();
    if len <= 64 {
        // The low 64 bits of the number are those of its i64 truncation.
        let m = n as u64;
        for (i, d) in dst.iter_mut().enumerate() {
            *d = 2 + ((m >> (len - 1 - i)) & 1) as u8;
        }
        return;
    }
    for (i, d) in dst.iter_mut().enumerate() {
        let shift = len - 1 - i;
        // Beyond the 128 bits of the number, its sign.
        *d = if (n >> shift.min(127)) & 1 == 1 { 3 } else { 2 };
    }
}

/// `decode` for a vector of any width.
fn decode_big(v: &[u8], signed: bool) -> Option<BigInt> {
    let mut n = BigInt::from(0);
    for (i, &b) in v.iter().enumerate() {
        let bit = match b {
            2 | 6 => 0,
            3 | 7 => 1,
            _ => return None,
        };
        n = if i == 0 && signed {
            BigInt::from(-bit)
        } else {
            (n << 1) + bit
        };
    }
    Some(n)
}

/// `encode` for a number of any size: its rightmost bits, in two's complement.
fn encode_big(dst: &mut [u8], n: &BigInt) {
    let bytes = n.to_signed_bytes_le();
    let fill = if n.sign() == num_bigint::Sign::Minus {
        0xff
    } else {
        0
    };
    let len = dst.len();
    for (i, d) in dst.iter_mut().enumerate() {
        let at = len - 1 - i;
        let byte = bytes.get(at / 8).copied().unwrap_or(fill);
        *d = 2 + ((byte >> (at % 8)) & 1);
    }
}

/// The elements of an operand as std_ulogic: those of a vector of bits (`kind` has 4,
/// numeric_bit) are 0 and 1, which stand two places lower.
fn digits(v: &[u8], kind: i64) -> std::borrow::Cow<'_, [u8]> {
    if kind & 4 == 0 {
        return v.into();
    }
    v.iter().map(|b| b + 2).collect()
}

/// A result of std_ulogic '0' and '1' as bits, when an operand was of bits.
fn bits_out(dst: &mut [u8], kind: i64) {
    if kind & 4 != 0 {
        dst.iter_mut().for_each(|d| *d = d.saturating_sub(2));
    }
}

/// The '0' and '1' of a vector turned into bits: after `rt_num_from_int` for numeric_bit.
pub extern "C" fn rt_num_bits(dst: i64, len: i64) -> i64 {
    // SAFETY: compiled code passes a buffer of `len` bytes.
    bits_out(unsafe { bytes_mut(dst, len) }, 4);
    0
}

/// `operand` for a vector of any width.
unsafe fn operand_big(p: i64, len: i64, kind: i64) -> Option<BigInt> {
    match kind {
        2 => Some(BigInt::from(p)),
        // SAFETY: the caller passes a buffer of `len` bytes for a vector.
        _ => decode_big(&digits(unsafe { bytes(p, len) }, kind), kind & 1 == 1),
    }
}

/// `+ - * / rem mod` and (6) `abs` of the second: none on a division by zero.
fn arith_big(op: i64, a: BigInt, b: BigInt) -> Option<BigInt> {
    let zero = BigInt::from(0);
    Some(match op {
        0 => a + b,
        1 => a - b,
        2 => a * b,
        6 => {
            if b < zero {
                -b
            } else {
                b
            }
        }
        _ if b == zero => return None,
        3 => a / b,
        4 => a % b,
        _ => ((a % &b) + &b) % &b,
    })
}

/// Whether an operand is a vector too wide for an i128.
fn wide(len: i64, kind: i64) -> bool {
    kind != 2 && len > NARROW
}

/// An operand: `kind` 0 unsigned vector, 1 signed vector, 2 integer (in `p`).
unsafe fn operand(p: i64, len: i64, kind: i64) -> Option<i128> {
    match kind {
        2 => Some(p as i128),
        // SAFETY: the caller passes a buffer of `len` bytes for a vector.
        _ => decode(&digits(unsafe { bytes(p, len) }, kind), kind & 1 == 1),
    }
}

/// `op`: 0 + 1 - 2 * 3 / 4 rem 5 mod.
#[allow(clippy::too_many_arguments)]
pub extern "C" fn rt_num_bin(
    op: i64,
    dst: i64,
    dlen: i64,
    a: i64,
    alen: i64,
    akind: i64,
    b: i64,
    blen: i64,
    bkind: i64,
) -> i64 {
    if dlen > NARROW || wide(alen, akind) || wide(blen, bkind) {
        // SAFETY: compiled code passes buffers of the given lengths.
        let (dst, a, b) = unsafe {
            (
                bytes_mut(dst, dlen),
                operand_big(a, alen, akind),
                operand_big(b, blen, bkind),
            )
        };
        let (Some(a), Some(b)) = (a, b) else {
            dst.fill(1);
            return 0;
        };
        match arith_big(op, a, b) {
            Some(r) => encode_big(dst, &r),
            None => k().fatal("numeric_std: division by zero"),
        }
        bits_out(dst, akind | bkind);
        return 0;
    }
    // SAFETY: compiled code passes buffers of the given lengths.
    let (dst, a, b) = unsafe {
        (
            bytes_mut(dst, dlen),
            operand(a, alen, akind),
            operand(b, blen, bkind),
        )
    };
    let (Some(a), Some(b)) = (a, b) else {
        dst.fill(1);
        return 0;
    };
    if (3..=5).contains(&op) && b == 0 {
        k().fatal("numeric_std: division by zero");
    }
    let r = match op {
        0 => a + b,
        1 => a - b,
        6 => b.abs(),
        2 => a.wrapping_mul(b),
        3 => a / b,
        4 => a % b,
        _ => ((a % b) + b) % b,
    };
    encode(dst, r);
    bits_out(dst, akind | bkind);
    0
}

/// `op`: 0 = 1 /= 2 < 3 <= 4 > 5 >=. A metavalue makes every comparison false, but `/=` true.
pub extern "C" fn rt_num_cmp(
    op: i64,
    a: i64,
    alen: i64,
    akind: i64,
    b: i64,
    blen: i64,
    bkind: i64,
) -> i64 {
    if wide(alen, akind) || wide(blen, bkind) {
        // SAFETY: compiled code passes buffers of the given lengths.
        let (a, b) = unsafe { (operand_big(a, alen, akind), operand_big(b, blen, bkind)) };
        let (Some(a), Some(b)) = (a, b) else {
            return (op == 1) as i64;
        };
        return [a == b, a != b, a < b, a <= b, a > b, a >= b][op as usize] as i64;
    }
    // SAFETY: compiled code passes buffers of the given lengths.
    let (a, b) = unsafe { (operand(a, alen, akind), operand(b, blen, bkind)) };
    let (Some(a), Some(b)) = (a, b) else {
        return (op == 1) as i64;
    };
    [a == b, a != b, a < b, a <= b, a > b, a >= b][op as usize] as i64
}

pub extern "C" fn rt_num_to_int(a: i64, len: i64, signed: i64) -> i64 {
    // SAFETY: compiled code passes a buffer of `len` bytes.
    unsafe { operand(a, len, signed & 5) }.unwrap_or(0) as i64
}

/// An index of Verilog: one with unknown bits is far out of any range, so that what it
/// selects reads as X and is not written.
pub extern "C" fn rt_vl_index(a: i64, len: i64, signed: i64) -> i64 {
    // SAFETY: compiled code passes a buffer of `len` bytes.
    decode(unsafe { bytes(a, len) }, signed != 0).map_or(-(1 << 40), |v| v as i64)
}

pub extern "C" fn rt_num_from_int(dst: i64, dlen: i64, v: i64) -> i64 {
    // SAFETY: compiled code passes a buffer of `dlen` bytes.
    encode(unsafe { bytes_mut(dst, dlen) }, v as i128);
    0
}

pub extern "C" fn rt_num_resize(dst: i64, dlen: i64, a: i64, alen: i64, signed: i64) -> i64 {
    // SAFETY: compiled code passes buffers of the given lengths.
    let (dst, a) = unsafe { (bytes_mut(dst, dlen), bytes(a, alen)) };
    let sign = signed & 1 != 0 && !a.is_empty();
    dst.fill(if sign {
        a[0]
    } else {
        2 - (signed & 4) as u8 / 2
    });
    // A signed result keeps the sign bit and the rightmost bits.
    let keep = a
        .len()
        .min(dst.len() - (sign && dst.len() < a.len()) as usize);
    let at = dst.len() - keep;
    dst[at..].copy_from_slice(&a[a.len() - keep..]);
    0
}

/// `op`: 0 left, 1 right; a right shift of a signed vector repeats the sign.
pub extern "C" fn rt_num_shift(op: i64, dst: i64, a: i64, len: i64, signed: i64, n: i64) -> i64 {
    // SAFETY: compiled code passes two buffers of `len` bytes.
    let (dst, a) = unsafe { (bytes_mut(dst, len), bytes(a, len)) };
    if op >= 2 {
        // Rotation: 2 to the left, 3 to the right. The leftmost element is first.
        let len = a.len().max(1) as i64;
        let n = (if op == 2 { n } else { -n }).rem_euclid(len) as usize;
        for (i, d) in dst.iter_mut().enumerate() {
            *d = a[(i + n) % a.len()];
        }
        return 0;
    }
    let n = (n.max(0) as usize).min(a.len());
    // numeric_bit (4 in `signed`): the zero of a bit.
    let zero = 2 - (signed & 4) as u8 / 2;
    if op == 0 {
        dst.fill(zero);
        dst[..a.len() - n].copy_from_slice(&a[n..]);
    } else {
        dst.fill(if signed & 1 != 0 && !a.is_empty() {
            a[0]
        } else {
            zero
        });
        dst[n..].copy_from_slice(&a[..a.len() - n]);
    }
    0
}

// std.textio. Characters are Latin-1 in VHDL; a line keeps them as `char`s.

/// The text that the `line` variable at `var` points to: a `line` is a pointer to a
/// string, kept as `new string` keeps one, after its left bound and its length.
fn line_text(var: i64) -> String {
    // SAFETY: compiled code passes the address of a line variable, 8 bytes, which holds
    // null or a block of `rt_new` with 16 bytes of bounds before the characters.
    unsafe {
        let block = *(var as *const i64);
        if block == 0 {
            return String::new();
        }
        let len = *((block + 8) as *const i64);
        bytes(block + 16, len).iter().map(|&b| b as char).collect()
    }
}

/// Makes the `line` variable at `var` point to a new string, and frees the old one.
fn line_put(var: i64, text: &str) {
    let raw: Vec<u8> = text.chars().map(|c| c as u8).collect();
    let block = rt_new(16 + raw.len() as i64);
    // SAFETY: as in `line_text`; the new block has room for the bounds and the text.
    unsafe {
        *(block as *mut i64) = 1;
        *((block + 8) as *mut i64) = raw.len() as i64;
        bytes_mut(block + 16, raw.len() as i64).copy_from_slice(&raw);
        rt_free(*(var as *const i64));
        *(var as *mut i64) = block;
    }
}

/// A character in a text is itself, also one that has a name (`lf`).
pub extern "C" fn rt_msg_code(v: i64) -> i64 {
    k().msg.push(v as u8 as char);
    0
}

/// The enumeration literal as textio writes it: a character without its quotes.
pub extern "C" fn rt_msg_char(v: i64, table: i64) -> i64 {
    let k = k();
    let name = k.enums[table as usize]
        .get(v as usize)
        .cloned()
        .unwrap_or_default();
    k.msg.push_str(
        name.strip_prefix('\'')
            .and_then(|n| n.strip_suffix('\''))
            .unwrap_or(&name),
    );
    0
}

/// An array of character literals (a `bit_vector`, say), without quotes.
pub extern "C" fn rt_msg_chars(p: i64, len: i64, table: i64) -> i64 {
    // SAFETY: compiled code passes a buffer of `len` bytes.
    for &b in unsafe { bytes(p, len) } {
        rt_msg_char(b as i64, table);
    }
    0
}

/// `l.all` in a message.
pub extern "C" fn rt_msg_line(var: i64) -> i64 {
    let k = k();
    let text = line_text(var);
    k.msg += &text;
    0
}

/// `deallocate(l)`: the line is empty again.
pub extern "C" fn rt_line_clear(var: i64) -> i64 {
    // SAFETY: compiled code passes the address of a line variable.
    unsafe {
        rt_free(*(var as *const i64));
        *(var as *mut i64) = 0;
    }
    0
}

/// `write(l, value, justified, field)`: appends the text built by the `rt_msg_*` calls.
pub extern "C" fn rt_line_write(var: i64, left: i64, field: i64) -> i64 {
    let k = k();
    let mut text = std::mem::take(&mut k.msg);
    let n = text.chars().count();
    let pad = (field.max(0) as usize).saturating_sub(n);
    // SAFETY: as in `line_text`: the old line is copied into the new block before it is freed.
    unsafe {
        let old_block = *(var as *const i64);
        let old: &[u8] = match old_block {
            0 => &[],
            b => bytes(b + 16, *((b + 8) as *const i64)),
        };
        let len = old.len() + pad + n;
        let block = rt_new(16 + len as i64);
        *(block as *mut i64) = 1;
        *((block + 8) as *mut i64) = len as i64;
        let dst = bytes_mut(block + 16, len as i64);
        let (head, rest) = dst.split_at_mut(old.len());
        head.copy_from_slice(old);
        let (chars, blanks) = match left != 0 {
            true => rest.split_at_mut(n),
            false => {
                let (blanks, chars) = rest.split_at_mut(pad);
                (chars, blanks)
            }
        };
        for (d, c) in chars.iter_mut().zip(text.chars()) {
            *d = c as u8;
        }
        blanks.fill(b' ');
        rt_free(old_block);
        *(var as *mut i64) = block;
    }
    // The buffer of the message is kept for the next one.
    text.clear();
    k.msg = text;
    0
}

/// `file_open`: mode 0 reads, 1 writes, 2 appends. Returns the `file_open_status` position.
pub extern "C" fn rt_file_open(var: i64, name: i64, len: i64, mode: i64, loc: i64) -> i64 {
    let k = k();
    // SAFETY: compiled code passes a file object's address and a buffer of `len` bytes.
    let (slot, name) = unsafe { (&mut *(var as *mut i64), bytes(name, len)) };
    let name: String = name.iter().map(|&b| b as char).collect();
    let opened = match mode {
        0 => std::fs::File::open(&name).map(|f| TextFile::Read(std::io::BufReader::new(f))),
        1 => std::fs::File::create(&name).map(TextFile::Write),
        _ => std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(&name)
            .map(TextFile::Write),
    };
    match opened {
        Ok(f) => {
            k.files.push(Some(f));
            *slot = k.files.len() as i64;
            0
        }
        // Without a status parameter, a file that cannot be opened ends the simulation.
        Err(e) if loc >= 0 => {
            let loc = k.locs[loc as usize].clone();
            k.fatal(&format!("cannot open file \"{name}\" ({e}) at {loc}"))
        }
        Err(e) => 1 + (e.kind() == std::io::ErrorKind::NotFound && mode == 0) as i64,
    }
}

pub extern "C" fn rt_file_close(var: i64) -> i64 {
    // SAFETY: compiled code passes a file object's address.
    let slot = unsafe { &mut *(var as *mut i64) };
    if *slot > 0 {
        k().files[*slot as usize - 1] = None;
    }
    *slot = 0;
    0
}

fn reader(k: &mut Kernel, file: i64, loc: i64) -> &mut std::io::BufReader<std::fs::File> {
    if !matches!(
        k.files.get((file - 1) as usize),
        Some(Some(TextFile::Read(_)))
    ) {
        let loc = k.locs[loc as usize].clone();
        k.fatal(&format!("the file is not open for reading at {loc}"));
    }
    match &mut k.files[file as usize - 1] {
        Some(TextFile::Read(r)) => r,
        _ => unreachable!(),
    }
}

pub extern "C" fn rt_endfile(file: i64, loc: i64) -> i64 {
    use std::io::BufRead;
    reader(k(), file, loc)
        .fill_buf()
        .map_or(1, |b| b.is_empty() as i64)
}

pub extern "C" fn rt_readline(file: i64, var: i64, loc: i64) -> i64 {
    use std::io::BufRead;
    let k = k();
    let mut raw = vec![];
    let _ = reader(k, file, loc).read_until(b'\n', &mut raw);
    while raw.last().is_some_and(|b| matches!(b, b'\n' | b'\r')) {
        raw.pop();
    }
    line_put(var, &raw.iter().map(|&b| b as char).collect::<String>());
    0
}

/// `write(f, value)` of a file that is not text: the bytes of the value, after their count
/// when `open` (a type without a fixed length).
pub extern "C" fn rt_file_put(file: i64, addr: i64, len: i64, open: i64, loc: i64) -> i64 {
    let k = k();
    // SAFETY: compiled code passes the address of a value of `len` bytes.
    let value = unsafe { bytes(addr, len) };
    let Some(Some(TextFile::Write(f))) = k.files.get_mut((file - 1) as usize) else {
        let loc = k.locs[loc as usize].clone();
        k.fatal(&format!("the file is not open for writing at {loc}"));
    };
    if open != 0 {
        let _ = f.write_all(&(len as u32).to_le_bytes());
    }
    let _ = f.write_all(value);
    0
}

/// `read(f, variable)` of a file that is not text (`open`: 1 when a count comes first, 2 for
/// the characters of a text file); the count of bytes the file had for it.
pub extern "C" fn rt_file_get(file: i64, addr: i64, len: i64, open: i64, loc: i64) -> i64 {
    use std::io::Read;
    let k = k();
    let mut count = [0; 4];
    let mut value = vec![0; len as usize];
    let r = reader(k, file, loc);
    let done = match open {
        0 => r.read_exact(&mut value),
        1 => r.read_exact(&mut count).and_then(|_| {
            value.resize(u32::from_le_bytes(count) as usize, 0);
            r.read_exact(&mut value)
        }),
        // A file of text read as characters: those that are left, `len` at most.
        _ => {
            value.clear();
            r.by_ref()
                .take(len as u64)
                .read_to_end(&mut value)
                .map(|_| ())
        }
    };
    if done.is_err() {
        let loc = k.locs[loc as usize].clone();
        k.fatal(&format!("`read` past the end of the file at {loc}"));
    }
    let fits = value.len().min(len as usize);
    // SAFETY: compiled code passes the address of a variable of `len` bytes.
    unsafe { std::ptr::copy_nonoverlapping(value.as_ptr(), addr as *mut u8, fits) };
    value.len() as i64
}

/// `write(f, text)`: the message built so far goes to the file as it is. On the
/// transcript, the line stays open until an end of line comes.
pub extern "C" fn rt_file_write(file: i64, loc: i64) -> i64 {
    let k = k();
    let text = std::mem::take(&mut k.msg);
    match k.files.get_mut((file - 1) as usize) {
        _ if file == -1 => {
            let text = std::mem::take(&mut *k.line.borrow_mut()) + &text;
            let (lines, open) = text.rsplit_once('\n').unwrap_or(("", &text));
            if text.contains('\n') {
                lines.split('\n').for_each(|line| crate::out!("# {line}"));
            }
            *k.line.borrow_mut() = open.to_string();
        }
        Some(Some(TextFile::Write(f))) => {
            let raw: Vec<u8> = text.chars().map(|c| c as u8).collect();
            let _ = f.write_all(&raw);
        }
        _ => {
            let loc = k.locs[loc as usize].clone();
            k.fatal(&format!("the file is not open for writing at {loc}"));
        }
    }
    0
}

/// The first half of `tee`: the line goes to the transcript and stays whole.
pub extern "C" fn rt_line_echo(var: i64) -> i64 {
    let text = line_text(var);
    k().transcript(if text.is_empty() { " " } else { &text });
    0
}

pub extern "C" fn rt_writeline(file: i64, var: i64, loc: i64) -> i64 {
    let k = k();
    let text = line_text(var);
    line_put(var, "");
    match k.files.get_mut((file - 1) as usize) {
        _ if file == -1 => {
            // What `write(output, text)` left open is the start of this line.
            let text = std::mem::take(&mut *k.line.borrow_mut()) + &text;
            k.transcript(if text.is_empty() { " " } else { &text })
        }
        Some(Some(TextFile::Write(f))) => {
            let mut raw: Vec<u8> = text.chars().map(|c| c as u8).collect();
            raw.push(b'\n');
            let _ = f.write_all(&raw);
        }
        _ => {
            let loc = k.locs[loc as usize].clone();
            k.fatal(&format!("the file is not open for writing at {loc}"));
        }
    }
    0
}

/// `read`: takes a value from the front of the line. `kind` 0 is one character
/// (its code), 1 an integer, 2 a word looked up in the enumeration `table`
/// (its position; one character when the literals are characters).
/// `rt_read_ok` tells whether a value was there.
pub extern "C" fn rt_line_read(var: i64, kind: i64, table: i64) -> i64 {
    let k = k();
    let l = line_text(var);
    let rest = if kind == 0 {
        l.as_str()
    } else {
        l.trim_start()
    };
    let chars = k
        .enums
        .get(table as usize)
        .is_some_and(|t| t.iter().any(|n| n.starts_with('\'')));
    let len = match kind {
        0 => rest.chars().next().map_or(0, char::len_utf8),
        2 if chars => rest.chars().next().map_or(0, char::len_utf8),
        1 => rest
            .char_indices()
            .take_while(|&(i, c)| c.is_ascii_digit() || i == 0 && matches!(c, '-' | '+'))
            .count(),
        // A real, and a time: a number, spaces, a unit.
        3 | 4 => {
            let digit = |c: char| c.is_ascii_digit() || "+-._eE".contains(c);
            let number = rest.len() - rest.trim_start_matches(digit).len();
            let unit = rest[number..].trim_start();
            let name = unit.len() - unit.trim_start_matches(char::is_alphabetic).len();
            match kind {
                3 => number,
                _ => rest.len() - unit.len() + name,
            }
        }
        _ => rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .map(char::len_utf8)
            .sum(),
    };
    let word = &rest[..len];
    let value = match kind {
        0 => word.chars().next().map(|c| c as i64),
        1 => word.parse::<i64>().ok(),
        3 | 4 => number(word, 1 - kind),
        _ => {
            let key = if chars {
                format!("'{word}'")
            } else {
                word.to_ascii_lowercase()
            };
            k.enums[table as usize]
                .iter()
                .position(|n| *n == key)
                .map(|p| p as i64)
        }
    };
    k.read_ok = value.is_some();
    let left = if value.is_some() {
        rest[len..].to_string()
    } else {
        l.clone()
    };
    line_put(var, &left);
    value.unwrap_or(0)
}

/// `read` of a string or vector: `len` elements, each a character of the
/// enumeration `table`; with `hex`, four elements per hexadecimal digit.
pub extern "C" fn rt_line_read_vec(var: i64, dst: i64, len: i64, table: i64, hex: i64) -> i64 {
    let k = k();
    let l = line_text(var);
    // SAFETY: compiled code passes a buffer of `len` bytes.
    let dst = unsafe { bytes_mut(dst, len) };
    let names = &k.enums[table as usize];
    let pos = |c: char| {
        names
            .iter()
            .position(|n| *n == format!("'{c}'"))
            .map(|p| p as u8)
    };
    let is_string = names.len() > 9;
    let rest = if is_string {
        l.as_str()
    } else {
        l.trim_start()
    };
    let mut out = vec![];
    let mut used = 0;
    for c in rest.chars() {
        if out.len() >= dst.len() {
            break;
        }
        if c == '_' && !is_string && !out.is_empty() {
            used += 1;
            continue;
        }
        match (hex != 0, c.to_digit(16)) {
            (true, Some(d)) => out.extend(
                (0..4)
                    .rev()
                    .filter_map(|b| pos(if d >> b & 1 == 1 { '1' } else { '0' })),
            ),
            (false, _) if pos(c).is_some() => out.push(pos(c).unwrap()),
            _ => break,
        }
        used += c.len_utf8();
    }
    // A hexadecimal value may be wider than the target by leading zero bits.
    let extra = out.len().saturating_sub(dst.len());
    k.read_ok = out.len() >= dst.len() && out[..extra].iter().all(|&b| Some(b) == pos('0'));
    if k.read_ok {
        dst.copy_from_slice(&out[extra..]);
    }
    let left = if k.read_ok {
        rest[used..].to_string()
    } else {
        l.clone()
    };
    line_put(var, &left);
    0
}

/// After a `read` without a `good` parameter: a value that was not there is an error.
pub extern "C" fn rt_read_ok(report: i64, loc: i64) -> i64 {
    let k = k();
    if report != 0 && !k.read_ok {
        let loc = k.locs[loc as usize].clone();
        k.transcript(&format!(
            "** Error: (textio) read found no value of the expected type at {loc}"
        ));
        k.errors += 1;
    }
    k.read_ok as i64
}

// Real numbers travel as the bits of an `f64` in an i64.

pub const R_SUB: i64 = 1;
pub const R_MUL: i64 = 2;
pub const R_DIV: i64 = 3;
pub const R_ABS: i64 = 4;
pub const R_EQ: i64 = 5;
pub const R_LT: i64 = 6;
pub const R_LE: i64 = 7;
pub const R_FROM_INT: i64 = 8;
pub const R_TO_INT: i64 = 9;
pub const R_POWI: i64 = 10;
pub const R_POW: i64 = 11;
/// The functions of `ieee.math_real`, from operation `R_MATH` on.
pub const R_MATH: i64 = 16;
pub const MATH: [&str; 28] = [
    "round", "ceil", "floor", "trunc", "sqrt", "cbrt", "exp", "log", "log2", "log10", "sin", "cos",
    "tan", "arcsin", "arccos", "arctan", "sign", "realmax", "realmin", "fmod", "sinh", "cosh",
    "tanh", "arcsinh", "arccosh", "arctanh", "arctan2", "logb",
];

/// `uniform` of `ieee.math_real`: the next value of its generator, in the open range 0 to 1.
/// The arithmetic is the one the package gives, so a seed yields the numbers of any simulator.
pub extern "C" fn rt_uniform(seed1: i64, seed2: i64, x: i64) -> i64 {
    // SAFETY: compiled code passes the addresses of two integers and a real, which may be
    // elements of a record at any offset.
    let (p1, p2) = (seed1 as *mut i64, seed2 as *mut i64);
    let (mut s1, mut s2) = unsafe { (p1.read_unaligned(), p2.read_unaligned()) };
    let k = s1 / 53668;
    s1 = 40014 * (s1 - k * 53668) - k * 12211;
    if s1 < 0 {
        s1 += 2147483563;
    }
    let k = s2 / 52774;
    s2 = 40692 * (s2 - k * 52774) - k * 3791;
    if s2 < 0 {
        s2 += 2147483399;
    }
    let mut z = s1 - s2;
    if z < 1 {
        z += 2147483562;
    }
    // SAFETY: as above.
    unsafe {
        p1.write_unaligned(s1);
        p2.write_unaligned(s2);
        (x as *mut f64).write_unaligned(z as f64 * 4.656613e-10);
    }
    0
}

/// One operation on reals: 0 adds, the `R_*` constants name the others.
/// Comparisons give 0 or 1, `R_TO_INT` an integer, `R_FROM_INT` takes one.
pub extern "C" fn rt_real(op: i64, a: i64, b: i64) -> i64 {
    let (x, y) = (f64::from_bits(a as u64), f64::from_bits(b as u64));
    let real = |v: f64| v.to_bits() as i64;
    match op {
        0 => real(x + y),
        R_SUB => real(x - y),
        R_MUL => real(x * y),
        R_DIV => real(x / y),
        R_ABS => real(x.abs()),
        R_EQ => (x == y) as i64,
        R_LT => (x < y) as i64,
        R_LE => (x <= y) as i64,
        R_FROM_INT => real(a as f64),
        // Halfway values round away from zero.
        R_TO_INT => x.round() as i64,
        R_POWI => real(x.powi(b as i32)),
        R_POW => real(x.powf(y)),
        _ => real(
            match MATH.get((op - R_MATH) as usize).copied().unwrap_or("") {
                "round" => x.round(),
                "ceil" => x.ceil(),
                "floor" => x.floor(),
                "trunc" => x.trunc(),
                "sqrt" => x.sqrt(),
                "cbrt" => x.cbrt(),
                "exp" => x.exp(),
                "log" => x.ln(),
                "log2" => x.log2(),
                "log10" => x.log10(),
                "sin" => x.sin(),
                "cos" => x.cos(),
                "tan" => x.tan(),
                "arcsin" => x.asin(),
                "arccos" => x.acos(),
                "arctan" => x.atan(),
                "sign" => {
                    if x > 0.0 {
                        1.0
                    } else if x < 0.0 {
                        -1.0
                    } else {
                        0.0
                    }
                }
                "sinh" => x.sinh(),
                "cosh" => x.cosh(),
                "tanh" => x.tanh(),
                "arcsinh" => x.asinh(),
                "arccosh" => x.acosh(),
                "arctanh" => x.atanh(),
                // `arctan(y, x)` and `log(x, base)`.
                "arctan2" => x.atan2(y),
                "logb" => x.ln() / y.ln(),
                "realmax" => x.max(y),
                "realmin" => x.min(y),
                // The sign of the result is the sign of the divisor, as for `mod`.
                _ => x - y * (x / y).floor(),
            },
        ),
    }
}

/// A real as `real'image` gives it.
// shortcut: C's "%e" form with six digits, which is what ModelSim prints as far as we know;
// check against Questa.
pub extern "C" fn rt_msg_real(v: i64) -> i64 {
    let x = f64::from_bits(v as u64);
    let text = format!("{x:.6e}");
    let (mantissa, exp) = text.split_once('e').unwrap_or((&text, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    k().msg.push_str(&format!(
        "{mantissa}e{}{:02}",
        if exp < 0 { '-' } else { '+' },
        exp.abs()
    ));
    0
}

/// Each element of `src` looked up in `table`: conversions between bit and std_ulogic.
pub extern "C" fn rt_map(dst: i64, src: i64, len: i64, table: i64) -> i64 {
    // SAFETY: compiled code passes two buffers of `len` bytes and a table that covers the source's values.
    let (dst, src) = unsafe { (bytes_mut(dst, len), bytes(src, len)) };
    for (d, s) in dst.iter_mut().zip(src) {
        *d = unsafe { *(table as *const u8).add(*s as usize) };
    }
    0
}

pub extern "C" fn rt_pow(a: i64, b: i64) -> i64 {
    // Past 64 bits it stays at the largest value, which no integer subtype holds: the
    // range check of what takes the result stops the simulation.
    a.saturating_pow(b.clamp(0, u32::MAX as i64) as u32)
}

// Verilog. A value is a vector of std_ulogic bytes, the most significant bit first;
// only 0, 1, X and Z occur.

/// A blocking or continuous assignment: the value is there at once, and what waits on it runs next.
pub extern "C" fn rt_vl_set(drv: i64, off: i64, src: i64, len: i64) -> i64 {
    let k = k();
    // SAFETY: compiled code passes a buffer of `len` bytes.
    let value = unsafe { bytes(src, len) };
    let d = &mut k.drivers[drv as usize];
    let r = off as usize - d.base..(off + len) as usize - d.base;
    if d.val[r.clone()] == *value && d.next[r.clone()] == *value {
        return 0;
    }
    d.next[r].copy_from_slice(value);
    // What it wakes runs in the next round, and sees the event there.
    let next = k.cycle + 1;
    k.update(&[(drv as u32, off as u32, len as u32)], next);
    0
}

/// `$readmemh` and `$readmemb`: words separated by blanks, `@address` in hexadecimal, comments.
/// `first` and `last` are the addresses given, or `i64::MIN`.
pub extern "C" fn rt_vl_readmem(mem: i64, first: i64, last: i64) -> i64 {
    let k = k();
    let m = &k.mems[mem as usize];
    let (drv, off, w, hex) = (m.drv as usize, m.off as usize, m.w as usize, m.hex);
    let (left, lo, hi) = (
        m.bounds.0,
        m.bounds.0.min(m.bounds.1),
        m.bounds.0.max(m.bounds.1),
    );
    let text = match std::fs::read_to_string(&m.file) {
        Ok(text) => text,
        Err(e) => {
            k.transcript(&format!("** Error: cannot read `{}`: {e}", m.file));
            k.errors += 1;
            return 0;
        }
    };
    // Comments are blanks.
    let mut clean = String::new();
    let mut rest = text.as_str();
    while let Some(at) = rest.find("//").into_iter().chain(rest.find("/*")).min() {
        clean.push_str(&rest[..at]);
        clean.push(' ');
        let end = if rest[at..].starts_with("//") {
            "\n"
        } else {
            "*/"
        };
        rest = rest[at..]
            .find(end)
            .map_or("", |e| &rest[at + e + end.len()..]);
    }
    clean.push_str(rest);
    // Without addresses, from the lowest one up; from `first` towards `last` otherwise.
    let mut address = if first == i64::MIN { lo } else { first };
    let step = if last != i64::MIN && last < address {
        -1
    } else {
        1
    };
    let stop = if last == i64::MIN {
        None
    } else {
        Some(last + step)
    };
    let per = if hex { 4 } else { 1 };
    for word in clean.split_whitespace() {
        if let Some(a) = word.strip_prefix('@') {
            address = i64::from_str_radix(a, 16).unwrap_or(address);
            continue;
        }
        let mut bits = vec![];
        for c in word.chars().filter(|c| *c != '_') {
            match c.to_ascii_lowercase() {
                'x' => bits.extend(std::iter::repeat_n(1, per)),
                'z' => bits.extend(std::iter::repeat_n(4, per)),
                c => match c.to_digit(1 << per) {
                    Some(v) => bits.extend((0..per).rev().map(|i| 2 + ((v >> i) & 1) as u8)),
                    None => {
                        k.transcript(&format!(
                            "** Error: `{word}` in `{}` is not a number",
                            m.file
                        ));
                        k.errors += 1;
                        return 0;
                    }
                },
            }
        }
        if Some(address) == stop {
            break;
        }
        if (lo..=hi).contains(&address) {
            // A word shorter than the memory's is extended with 0, a longer one loses its left.
            let mut value = vec![2; w.saturating_sub(bits.len())];
            value.extend_from_slice(&bits[bits.len().saturating_sub(w)..]);
            let at = off + (address - left).unsigned_abs() as usize * w - k.drivers[drv].base;
            k.drivers[drv].next[at..at + w].copy_from_slice(&value);
        }
        address += step;
    }
    let len = ((hi - lo + 1) as usize * w) as u32;
    let next = k.cycle + 1;
    k.update(&[(drv as u32, off as u32, len)], next);
    0
}

/// Whether `len` bytes at `pos` lie within `lo..hi`: a select with an index out of range.
pub extern "C" fn rt_vl_in(pos: i64, len: i64, lo: i64, hi: i64) -> i64 {
    (pos >= lo && pos + len <= hi) as i64
}

/// Reads `len` bytes at `pos` of the memory at `base`; X when out of `lo..hi`.
pub extern "C" fn rt_vl_sel(dst: i64, base: i64, pos: i64, len: i64, lo: i64, hi: i64) -> i64 {
    // SAFETY: compiled code passes a buffer of `len` bytes and a net that spans `lo..hi`.
    let dst = unsafe { bytes_mut(dst, len) };
    match rt_vl_in(pos, len, lo, hi) {
        0 => dst.fill(1),
        _ => dst.copy_from_slice(unsafe { bytes(base + pos, len) }),
    }
    0
}

/// `op`: 0 + 1 - 2 * 3 / 4 %. An unknown bit, or a division by zero, makes the result X.
pub extern "C" fn rt_vl_arith(op: i64, dst: i64, a: i64, b: i64, len: i64, signed: i64) -> i64 {
    if len > NARROW {
        // SAFETY: compiled code passes three buffers of `len` bytes.
        let (dst, a, b) = unsafe {
            (
                bytes_mut(dst, len),
                decode_big(bytes(a, len), signed != 0),
                decode_big(bytes(b, len), signed != 0),
            )
        };
        match a.zip(b).and_then(|(a, b)| arith_big(op, a, b)) {
            Some(r) => encode_big(dst, &r),
            None => dst.fill(1),
        }
        return 0;
    }
    // SAFETY: compiled code passes three buffers of `len` bytes.
    let (dst, a, b) = unsafe {
        (
            bytes_mut(dst, len),
            decode(bytes(a, len), signed != 0),
            decode(bytes(b, len), signed != 0),
        )
    };
    let r = match (a, b, op) {
        (Some(a), Some(b), 0) => Some(a.wrapping_add(b)),
        (Some(a), Some(b), 1) => Some(a.wrapping_sub(b)),
        (Some(a), Some(b), 2) => Some(a.wrapping_mul(b)),
        (Some(a), Some(b), 3) if b != 0 => Some(a / b),
        (Some(a), Some(b), 4) if b != 0 => Some(a % b),
        _ => None,
    };
    match r {
        Some(r) => encode(dst, r),
        None => dst.fill(1),
    }
    0
}

/// The condition of `?:`: 1 true, 0 false, 2 unknown.
pub extern "C" fn rt_vl_cond(a: i64, len: i64) -> i64 {
    // SAFETY: compiled code passes a buffer of `len` bytes.
    let a = unsafe { bytes(a, len) };
    if a.contains(&3) {
        1
    } else if a.iter().all(|&b| b == 2) {
        0
    } else {
        2
    }
}

/// Both values of a `?:` whose condition is unknown: a bit is known where they agree.
pub extern "C" fn rt_vl_merge(dst: i64, src: i64, len: i64) -> i64 {
    // SAFETY: compiled code passes two buffers of `len` bytes.
    let (dst, src) = unsafe { (bytes_mut(dst, len), bytes(src, len)) };
    for (d, s) in dst.iter_mut().zip(src) {
        if *d != *s || *d < 2 || *d > 3 {
            *d = 1;
        }
    }
    0
}

/// A shift by the `blen` bits at `by`, as `rt_num_shift`: an unknown amount makes the result X.
pub extern "C" fn rt_vl_shift(
    op: i64,
    dst: i64,
    a: i64,
    len: i64,
    signed: i64,
    by: i64,
    blen: i64,
) -> i64 {
    // SAFETY: compiled code passes buffers of the given lengths.
    match decode(unsafe { bytes(by, blen) }, false) {
        Some(n) => rt_num_shift(op, dst, a, len, signed, n.clamp(0, len as i128) as i64),
        None => {
            unsafe { bytes_mut(dst, len) }.fill(1);
            0
        }
    }
}

/// One bit from a vector, at the right of `dst`. `op`: 0 & 1 | 2 ^ (reductions), then their
/// negations 3 4 5, 6 `!`, 7 whether the vector is not zero.
pub extern "C" fn rt_vl_reduce(op: i64, dst: i64, dlen: i64, a: i64, len: i64) -> i64 {
    // SAFETY: compiled code passes buffers of the given lengths.
    let (dst, a) = unsafe { (bytes_mut(dst, dlen), bytes(a, len)) };
    let (table, start) = match op {
        0 | 3 => (&AND, 3),
        2 | 5 => (&XOR, 2),
        _ => (&OR, 2),
    };
    let bit = a
        .iter()
        .fold(start, |acc, &b| table[acc as usize * 9 + b as usize]);
    dst.fill(2);
    if let Some(last) = dst.last_mut() {
        *last = if matches!(op, 3..=6) {
            NOT[bit as usize]
        } else {
            bit
        };
    }
    0
}

/// A comparison, as one bit at the right of `dst`. `op`: 0 == 1 != 2 < 3 <= 4 > 5 >= (X if a
/// bit is unknown), 6 === 7 !==.
pub extern "C" fn rt_vl_cmp(
    op: i64,
    dst: i64,
    dlen: i64,
    a: i64,
    b: i64,
    len: i64,
    signed: i64,
) -> i64 {
    // SAFETY: compiled code passes buffers of the given lengths.
    let (dst, a, b) = unsafe { (bytes_mut(dst, dlen), bytes(a, len), bytes(b, len)) };
    let order = |x: std::cmp::Ordering| {
        use std::cmp::Ordering::{Equal, Greater, Less};
        [
            x == Equal,
            x != Equal,
            x == Less,
            x != Greater,
            x == Greater,
            x != Less,
        ][op as usize]
    };
    let bit = if op >= 6 {
        Some((a == b) == (op == 6))
    } else if len > NARROW {
        (decode_big(a, signed != 0).zip(decode_big(b, signed != 0))).map(|(x, y)| order(x.cmp(&y)))
    } else {
        (decode(a, signed != 0).zip(decode(b, signed != 0))).map(|(x, y)| order(x.cmp(&y)))
    };
    dst.fill(2);
    if let Some(last) = dst.last_mut() {
        *last = bit.map_or(1, |b| 2 + b as u8);
    }
    0
}

/// Whether a condition holds: some bit is 1.
pub extern "C" fn rt_vl_true(a: i64, len: i64) -> i64 {
    // SAFETY: compiled code passes a buffer of `len` bytes.
    unsafe { bytes(a, len) }.contains(&3) as i64
}

/// Whether a `case` item matches. `mode`: 0 `case`, 1 `casez` (Z is a wildcard), 2 `casex` (X too).
pub extern "C" fn rt_vl_case(a: i64, b: i64, len: i64, mode: i64) -> i64 {
    // SAFETY: compiled code passes two buffers of `len` bytes.
    let (a, b) = unsafe { (bytes(a, len), bytes(b, len)) };
    let wild = |x: u8| mode >= 1 && x == 4 || mode == 2 && x == 1;
    a.iter().zip(b).all(|(&x, &y)| x == y || wild(x) || wild(y)) as i64
}

/// Appends a value to the message of `$display`, as the format letter `kind` asks; `plain`
/// is the `0` of `%0d`: no padding to the widest value.
pub extern "C" fn rt_vl_msg(kind: i64, p: i64, len: i64, signed: i64, plain: i64) -> i64 {
    let k = k();
    // SAFETY: compiled code passes a buffer of `len` bytes.
    let v = unsafe { bytes(p, len) };
    let digit = |group: &[u8], radix: u32| match decode(group, false) {
        Some(n) => char::from_digit(n as u32, radix).unwrap(),
        // In lower case when every bit of the digit is unknown, in upper case when some are.
        None if group.iter().all(|&b| b == 4) => 'z',
        None if group.iter().all(|&b| b == 1) => 'x',
        None if group.contains(&1) => 'X',
        None => 'Z',
    };
    let text = match kind as u8 {
        b'b' => v.iter().map(|b| digit(&[*b], 2)).collect(),
        b'h' | b'x' | b'o' => {
            let (bits, radix) = if kind as u8 == b'o' { (3, 8) } else { (4, 16) };
            // The leftmost digit may have fewer bits.
            let mut digits: Vec<char> = v.rchunks(bits).map(|g| digit(g, radix)).collect();
            digits.reverse();
            digits.into_iter().collect()
        }
        b'c' => decode(v, false)
            .map_or('?', |n| n as u8 as char)
            .to_string(),
        b's' => {
            // `signed`: a vector that is no `string`, whose zeros at the left are spaces.
            let chars: Vec<u8> = (v.rchunks(8).rev())
                .map(|c| decode(c, false).unwrap_or(0) as u8)
                .collect();
            let lead = chars.iter().take_while(|&&c| c == 0).count();
            let pad = if signed != 0 { lead } else { 0 };
            let rest = chars[lead..]
                .iter()
                .filter(|&&c| c != 0)
                .map(|&c| c as char);
            " ".repeat(pad) + &rest.collect::<String>()
        }
        b't' => {
            // A time, in the precision of `timescale.
            let t = decode(v, false).map_or("x".into(), |n| {
                (n as u64 * k.vl_scale.0 / k.vl_scale.1.max(1)).to_string()
            });
            if plain != 0 { t } else { format!("{t:>20}") }
        }
        _ => {
            let t = decode_big(v, signed != 0).map_or(
                if v.iter().all(|&b| b == 4) {
                    "z".into()
                } else {
                    "x".into()
                },
                |n| n.to_string(),
            );
            // As wide as the widest value of this many bits.
            let bits = (len.max(1) - (signed != 0) as i64) as usize;
            let widest = (BigInt::from(1) << bits) - (signed == 0) as i32;
            let width = widest.to_string().len() + (signed != 0) as usize;
            if plain != 0 {
                t
            } else {
                format!("{t:>width$}")
            }
        }
    };
    k.msg.push_str(&text);
    0
}

/// `$display` and `$write`: prints the message built so far. The transcript is written
/// line by line, so `$write` keeps a line that is not ended for what comes next.
///
/// `to`: 1 the transcript, or what `$fopen` gave: a file, or a set of them with one bit for
/// each and bit 0 for the transcript.
pub extern "C" fn rt_vl_print(newline: i64, to: i64) -> i64 {
    use std::io::Write;
    let k = k();
    let mut text = std::mem::take(&mut k.msg);
    if newline != 0 {
        text.push('\n');
    }
    // The number comes from 32 bits of the design.
    let to = to & 0xffff_ffff;
    let set = to & (1 << 31) == 0;
    for (id, file) in &mut k.vl_files {
        if let (true, Some(f)) = (
            *id == to || set && *id & to != 0 && *id & (1 << 31) == 0,
            file,
        ) {
            // shortcut: a write that fails (disk full) is not reported.
            let _ = f.write_all(text.as_bytes());
        }
    }
    if !set || to & 1 == 0 {
        return 0;
    }
    let text = std::mem::take(&mut *k.line.borrow_mut()) + &text;
    let (lines, open) = text.rsplit_once('\n').unwrap_or(("", &text));
    if text.contains('\n') {
        lines.split('\n').for_each(|line| crate::out!("# {line}"));
    }
    *k.line.borrow_mut() = open.to_string();
    0
}

/// The functions of Verilog on real numbers, by their place here.
pub const REAL_FNS: [&str; 20] = [
    "$sqrt", "$ln", "$log10", "$exp", "$floor", "$ceil", "$sin", "$cos", "$tan", "$asin", "$acos",
    "$atan", "$sinh", "$cosh", "$tanh", "$pow", "$atan2", "$hypot", "$asinh", "$acosh",
];

pub fn real_fn(code: i64, a: f64, b: f64) -> f64 {
    match code {
        0 => a.sqrt(),
        1 => a.ln(),
        2 => a.log10(),
        3 => a.exp(),
        4 => a.floor(),
        5 => a.ceil(),
        6 => a.sin(),
        7 => a.cos(),
        8 => a.tan(),
        9 => a.asin(),
        10 => a.acos(),
        11 => a.atan(),
        12 => a.sinh(),
        13 => a.cosh(),
        14 => a.tanh(),
        15 => a.powf(b),
        16 => a.atan2(b),
        17 => a.hypot(b),
        18 => a.asinh(),
        _ => a.acosh(),
    }
}

/// `op`: 0 + 1 - 2 * 3 / 4 ** 5 %.
pub fn real_op(op: i64, a: f64, b: f64) -> f64 {
    match op {
        0 => a + b,
        1 => a - b,
        2 => a * b,
        3 => a / b,
        4 => a.powf(b),
        _ => a % b,
    }
}

/// `code`: == != < <= > >= === !==.
pub fn real_compare(code: i64, a: f64, b: f64) -> bool {
    match code {
        0 | 6 => a == b,
        1 | 7 => a != b,
        2 => a < b,
        3 => a <= b,
        4 => a > b,
        _ => a >= b,
    }
}

fn real(bits: i64) -> f64 {
    f64::from_bits(bits as u64)
}

pub extern "C" fn rt_vl_rbin(op: i64, a: i64, b: i64) -> i64 {
    real_op(op, real(a), real(b)).to_bits() as i64
}

pub extern "C" fn rt_vl_rfn(code: i64, a: i64, b: i64) -> i64 {
    real_fn(code, real(a), real(b)).to_bits() as i64
}

pub extern "C" fn rt_vl_rcmp(code: i64, a: i64, b: i64) -> i64 {
    real_compare(code, real(a), real(b)) as i64
}

/// `c` as `rt_vl_cond` gives it: `a` when true.
pub extern "C" fn rt_vl_rsel(c: i64, a: i64, b: i64) -> i64 {
    if c == 1 { a } else { b }
}

/// A vector as a real number. `how`: 0 an unsigned integer, 1 a signed one, 2 the 64 bits
/// of a real number. Unknown bits give 0.
pub extern "C" fn rt_vl_to_real(src: i64, len: i64, how: i64) -> i64 {
    // SAFETY: compiled code passes a buffer of `len` bytes.
    let v = decode(unsafe { bytes(src, len) }, how == 1);
    match how {
        2 => v.unwrap_or(0) as i64,
        _ => (v.unwrap_or(0) as f64).to_bits() as i64,
    }
}

/// A real number into a vector. `how`: 0 rounded, 1 cut towards zero, 2 its 64 bits.
pub extern "C" fn rt_vl_from_real(dst: i64, dlen: i64, x: i64, how: i64) -> i64 {
    let v = match how {
        0 => real(x).round() as i128,
        1 => real(x).trunc() as i128,
        _ => x as u64 as i128,
    };
    // SAFETY: compiled code passes a buffer of `dlen` bytes.
    encode(unsafe { bytes_mut(dst, dlen) }, v);
    0
}

/// `$realtime`: the time in the unit of `timescale, with its fraction.
pub extern "C" fn rt_vl_realtime() -> i64 {
    let k = k();
    (k.now as f64 / k.vl_scale.0.max(1) as f64).to_bits() as i64
}

/// A delay that is a real number of units, in femtoseconds.
pub extern "C" fn rt_vl_rdelay(x: i64, unit: i64) -> i64 {
    (real(x) * unit as f64).round().max(0.0) as i64
}

/// `%e` as C prints it: `1.500000e+00`.
fn c_exp(x: f64, digits: usize) -> String {
    let text = format!("{x:.digits$e}");
    let (mantissa, exp) = text.split_once('e').unwrap_or((&text, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    format!(
        "{mantissa}e{}{:02}",
        if exp < 0 { '-' } else { '+' },
        exp.abs()
    )
}

/// `%f`, `%e` and `%g` of a real number, as C prints them. `digits`: -1 for the usual 6.
pub fn c_real(kind: u8, x: f64, wide: usize, digits: i64) -> String {
    let p = if digits < 0 { 6 } else { digits as usize };
    let text = match kind {
        b'f' => format!("{x:.p$}"),
        b'e' => c_exp(x, p),
        _ => {
            // The shorter of the two, without the zeros at the end.
            let p = p.max(1);
            let exp: i32 = c_exp(x, p - 1)
                .rsplit('e')
                .next()
                .and_then(|e| e.parse().ok())
                .unwrap_or(0);
            let trim = |t: &str| match t.contains('.') {
                true => t.trim_end_matches('0').trim_end_matches('.').to_string(),
                false => t.to_string(),
            };
            if x == 0.0 {
                "0".to_string()
            } else if exp < -4 || exp >= p as i32 {
                let e = c_exp(x, p - 1);
                let (mantissa, exp) = e.split_once('e').unwrap_or((&e, ""));
                format!("{}e{exp}", trim(mantissa))
            } else {
                trim(&format!("{x:.*}", (p as i32 - 1 - exp).max(0) as usize))
            }
        }
    };
    format!("{text:>wide$}")
}

/// `$sformatf`: what was added to the message since `mark`, as a text at the right of the
/// `len` bits at `dst`, with zeros before it.
pub extern "C" fn rt_vl_msg_bits(mark: i64, dst: i64, len: i64) -> i64 {
    let text = k().msg.split_off(mark as usize);
    // SAFETY: compiled code passes a buffer of `len` bytes.
    let dst = unsafe { bytes_mut(dst, len) };
    dst.fill(2);
    let bits = text
        .chars()
        .flat_map(|c| (0..8).rev().map(move |i| 2 + ((c as u8 >> i) & 1)));
    let bits: Vec<u8> = bits.collect();
    let n = bits.len().min(dst.len());
    let at = dst.len() - n;
    dst[at..].copy_from_slice(&bits[bits.len() - n..]);
    0
}

pub extern "C" fn rt_vl_msg_real(kind: i64, x: i64, wide: i64, digits: i64) -> i64 {
    k().msg
        .push_str(&c_real(kind as u8, real(x), wide.max(0) as usize, digits));
    0
}

/// `$fopen`: `mode` 0 for a bit in a set of files, 1 to write, 2 to append. Gives 0 when
/// the file cannot be opened.
pub extern "C" fn rt_vl_fopen(path: i64, len: i64, mode: i64) -> i64 {
    let k = k();
    // SAFETY: compiled code passes a buffer of `len` bytes.
    let path = String::from_utf8_lossy(unsafe { bytes(path, len) }).to_string();
    let mut how = std::fs::OpenOptions::new();
    how.create(true)
        .write(true)
        .append(mode == 2)
        .truncate(mode != 2);
    let Ok(file) = how.open(&path) else {
        return 0;
    };
    let sets = k.vl_files.iter().filter(|f| f.0 & (1 << 31) == 0).count();
    let id = match mode {
        0 if sets >= 30 => return 0,
        0 => 2 << sets,
        // As other simulators: bit 31, and numbers from 3 as 0, 1 and 2 are the standard files.
        _ => (1 << 31) | (3 + k.vl_files.len() as i64 - sets as i64),
    };
    k.vl_files.push((id, Some(file)));
    id
}

pub extern "C" fn rt_vl_fclose(file: i64) -> i64 {
    k().vl_files
        .iter_mut()
        .filter(|f| f.0 == file & 0xffff_ffff)
        .for_each(|f| f.1 = None);
    0
}

/// The running process runs once more when nothing else is left to do at the current time.
pub extern "C" fn rt_postpone() -> i64 {
    let k = k();
    k.postponed.push(k.cur_proc);
    0
}

/// `$random`: the generator of IEEE 1364, so that a testbench behaves as in other simulators.
pub extern "C" fn rt_vl_random() -> i64 {
    let k = k();
    if k.seed == 0 {
        k.seed = 259341593;
    }
    k.seed = k.seed.wrapping_mul(69069).wrapping_add(1);
    let c = f32::from_bits((k.seed as u32 >> 9) | 0x3f80_0000) as f64;
    let c = c + c * 0.00000011920928955078125;
    let uniform = 4294967295.0 * (c - 1.0) - 2147483648.0;
    let r = (uniform + 2147483648.0) / 4294967295.0 * 4294967296.0 - 2147483648.0;
    (if r >= 0.0 { r } else { r - 1.0 }) as i32 as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_and_encode_agree() {
        assert_eq!(decode(&[2, 3, 7, 3], false), Some(7));
        assert_eq!(decode(&[3, 3, 6, 3], true), Some(-3));
        assert_eq!(decode(&[3, 4, 3], false), None);
        assert_eq!(decode(&[], true), Some(0));
        assert_eq!(decode(&[3; 64], true), Some(-1));
        assert_eq!(decode(&[3; 64], false), Some(u64::MAX as i128));
        for n in [
            0i128,
            5,
            -5,
            i64::MIN as i128,
            i64::MAX as i128,
            1 << 70,
            -(1 << 70),
        ] {
            for len in [1, 7, 33, 64, 65, 100] {
                let mut v = vec![0u8; len];
                encode(&mut v, n);
                let mask = (1i128 << len) - 1;
                assert_eq!(
                    decode(&v, false).unwrap() & mask,
                    n & mask,
                    "n {n} len {len}"
                );
            }
        }
    }

    #[test]
    fn tables() {
        // '1' and 'H' is '1'; '0' resolved with '1' is 'X'; 'Z' yields to a driver.
        assert_eq!(AND[3 * 9 + 7], 3);
        assert_eq!(RESOLVE[2 * 9 + 3], 1);
        assert_eq!(RESOLVE[4 * 9 + 3], 3);
        assert_eq!(NAND[3 * 9 + 3], 2);
    }

    #[test]
    fn numeric() {
        assert_eq!(decode(&[3, 2, 3], false), Some(5));
        assert_eq!(decode(&[3, 2, 3], true), Some(-3));
        assert_eq!(decode(&[3, 0, 3], false), None);
        let mut out = [0u8; 4];
        encode(&mut out, -3);
        assert_eq!(out, [3, 3, 2, 3]);
        // resize(signed "101", 5) sign-extends; resize(signed "10011", 3) keeps the sign.
        let (a, mut d) = ([3u8, 2, 3], [0u8; 5]);
        rt_num_resize(d.as_mut_ptr() as i64, 5, a.as_ptr() as i64, 3, 1);
        assert_eq!(d, [3, 3, 3, 2, 3]);
        let (a, mut d) = ([3u8, 2, 2, 3, 3], [0u8; 3]);
        rt_num_resize(d.as_mut_ptr() as i64, 3, a.as_ptr() as i64, 5, 1);
        assert_eq!(d, [3, 3, 3]);
    }
}
