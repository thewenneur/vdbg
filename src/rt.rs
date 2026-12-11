//! Simulation kernel: nets, drivers, the event queue, and the helpers that
//! compiled code calls. Values are bytes: one per enumeration element
//! (std_logic is its position in "UX01ZWLH-"), eight per integer or time.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};
use std::io::Write;

pub const NONE: u32 = u32::MAX;
pub const FS_PER_NS: u64 = 1_000_000;

/// How a net is written to a waveform file.
#[derive(Clone, PartialEq)]
pub enum Kind {
    Logic,
    Int,
    /// Enumeration literals, by position.
    Enum(u32),
    Other,
}

pub struct Net {
    /// Every hierarchical name of the net: a port shares its actual's net.
    pub names: Vec<String>,
    pub cur: *mut u8,
    pub prev: *mut u8,
    pub len: usize,
    /// The cycle of the last event.
    pub stamp: u64,
    pub drivers: Vec<u32>,
    pub waits: Vec<u32>,
    pub resolved: bool,
    pub kind: Kind,
    dirty: bool,
}

pub struct Driver {
    pub net: u32,
    pub val: Vec<u8>,
    /// The bytes of the net this driver drives.
    pub mask: Vec<bool>,
    pending: VecDeque<(u64, u32, Vec<u8>)>,
}

pub struct Proc {
    pub func: usize,
    pub path: String,
    state: i64,
    waiting: u32,
    /// Bumped by each wait, so that an older timeout is ignored.
    token: u64,
    timed_out: bool,
    queued: bool,
}

pub struct Wait {
    pub proc: u32,
    /// `(net, byte offset, byte length)`.
    pub sens: Vec<(u32, u32, u32)>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Ev {
    Drv(u32),
    Proc(u32, u64),
}

#[derive(Default)]
pub struct Kernel {
    pub now: u64,
    cycle: u64,
    delta: u32,
    initialized: bool,
    started: bool,
    pub nets: Vec<Net>,
    pub drivers: Vec<Driver>,
    pub procs: Vec<Proc>,
    pub waits: Vec<Wait>,
    /// Functions that compute initial values, run once before the processes.
    pub inits: Vec<usize>,
    pub enums: Vec<Vec<String>>,
    pub locs: Vec<String>,
    delta_q: Vec<(u32, u32, Vec<u8>)>,
    timed: BinaryHeap<Reverse<(u64, u64, Ev)>>,
    seq: u64,
    runnable: Vec<u32>,
    cur_proc: u32,
    pub finished: bool,
    /// Assertions of severity error or failure.
    pub errors: u32,
    msg: String,
    vcd: Option<std::io::BufWriter<std::fs::File>>,
    vcd_time: u64,
    arena: Vec<Box<[u8]>>,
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

unsafe fn bytes<'a>(p: i64, len: i64) -> &'a [u8] {
    unsafe { std::slice::from_raw_parts(p as *const u8, len as usize) }
}

unsafe fn bytes_mut<'a>(p: i64, len: i64) -> &'a mut [u8] {
    unsafe { std::slice::from_raw_parts_mut(p as *mut u8, len as usize) }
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

    pub fn add_net(&mut self, name: String, len: usize, kind: Kind, resolved: bool) -> u32 {
        let (cur, prev) = (self.alloc(len), self.alloc(len));
        self.nets.push(Net {
            names: vec![name],
            cur,
            prev,
            len,
            stamp: u64::MAX,
            drivers: vec![],
            waits: vec![],
            resolved,
            kind,
            dirty: false,
        });
        self.nets.len() as u32 - 1
    }

    pub fn add_driver(&mut self, net: u32) -> u32 {
        let len = self.nets[net as usize].len;
        self.drivers.push(Driver {
            net,
            val: vec![0; len],
            mask: vec![false; len],
            pending: VecDeque::new(),
        });
        self.nets[net as usize].drivers.push(self.drivers.len() as u32 - 1);
        self.drivers.len() as u32 - 1
    }

    pub fn add_proc(&mut self, path: String) -> u32 {
        self.procs.push(Proc {
            func: 0,
            path,
            state: 0,
            waiting: NONE,
            token: 0,
            timed_out: false,
            queued: false,
        });
        self.procs.len() as u32 - 1
    }

    pub fn add_wait(&mut self, proc: u32) -> u32 {
        self.waits.push(Wait { proc, sens: vec![] });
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
        let mut vars: Vec<(&str, usize)> = (self.nets.iter().enumerate())
            .filter(|(_, n)| n.kind != Kind::Other)
            .flat_map(|(i, n)| n.names.iter().map(move |name| (name.as_str(), i)))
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
            let n = &self.nets[i];
            let (ty, bits) = match n.kind {
                Kind::Logic => ("wire", n.len),
                Kind::Enum(e) if self.enums[e as usize].len() == 2 => ("wire", 1),
                _ => ("integer", 32),
            };
            writeln!(w, "$var {ty} {bits} n{i} {leaf} $end")?;
        }
        for _ in &scope {
            writeln!(w, "$upscope $end")?;
        }
        writeln!(w, "$enddefinitions $end\n#{}", self.now)?;
        self.vcd_time = self.now;
        self.vcd = Some(w);
        for i in 0..self.nets.len() {
            self.dump(i);
        }
        Ok(())
    }

    fn dump(&mut self, net: usize) {
        if self.vcd.is_none() || self.nets[net].kind == Kind::Other {
            return;
        }
        let cur = self.net_bytes(net).0;
        let text = match self.nets[net].kind {
            Kind::Logic => {
                let bits: String = cur.iter().map(|&b| b"xx01zx01x"[b as usize % 9] as char).collect();
                if bits.len() == 1 { format!("{bits}n{net}") } else { format!("b{bits} n{net}") }
            }
            Kind::Enum(e) if self.enums[e as usize].len() == 2 => format!("{}n{net}", cur[0]),
            // shortcut: enumerations are dumped as their position, until the dump is FST or carries names.
            Kind::Enum(_) => format!("b{:b} n{net}", cur[0]),
            _ => format!("b{:b} n{net}", i64::from_le_bytes(cur[..8].try_into().unwrap()) as u32),
        };
        let w = self.vcd.as_mut().unwrap();
        if self.vcd_time != self.now {
            self.vcd_time = self.now;
            let _ = writeln!(w, "#{}", self.now);
        }
        let _ = writeln!(w, "{text}");
    }

    /// Computes the initial values. Runs once, before the first cycle or dump.
    fn init(&mut self) {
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
        for i in 0..self.nets.len() {
            let (cur, prev) = self.net_bytes(i);
            prev.copy_from_slice(cur);
        }
        for d in &mut self.drivers {
            let n = &self.nets[d.net as usize];
            // SAFETY: as in `net_bytes`.
            d.val.copy_from_slice(unsafe { std::slice::from_raw_parts(n.cur, n.len) });
        }
    }

    /// Runs until `until` (exclusive), a `finish`, or until nothing is scheduled.
    pub fn run(&mut self, until: Option<u64>) {
        self.init();
        if !self.started {
            self.started = true;
            self.runnable = (0..self.procs.len() as u32).collect();
            self.run_procs();
        }
        while !self.finished {
            if self.delta_q.is_empty() {
                let Some(Reverse((t, _, _))) = self.timed.peek() else { break };
                let t = *t;
                if until.is_some_and(|u| t >= u) {
                    break;
                }
                self.now = t;
                self.delta = 0;
            } else {
                self.delta += 1;
                if self.delta > 10_000 {
                    self.transcript(&format!("** Error: iteration limit 10000 reached at time {}.", fmt_time(self.now)));
                    self.errors += 1;
                    self.finished = true;
                    break;
                }
            }
            self.cycle += 1;
            let mut updates = std::mem::take(&mut self.delta_q);
            while self.timed.peek().is_some_and(|Reverse((t, _, _))| *t == self.now) {
                match self.timed.pop().unwrap().0.2 {
                    Ev::Drv(d) => {
                        let pending = &mut self.drivers[d as usize].pending;
                        while pending.front().is_some_and(|p| p.0 <= self.now) {
                            let (_, off, bytes) = pending.pop_front().unwrap();
                            updates.push((d, off, bytes));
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
                }
            }
            self.update(updates);
            self.run_procs();
        }
        if let Some(u) = until.filter(|_| !self.finished) {
            self.now = u;
        }
        if let Some(w) = &mut self.vcd {
            let _ = writeln!(w, "#{}", self.now);
            let _ = w.flush();
        }
    }

    fn update(&mut self, updates: Vec<(u32, u32, Vec<u8>)>) {
        let mut dirty = vec![];
        for (d, off, bytes) in updates {
            let drv = &mut self.drivers[d as usize];
            drv.val[off as usize..off as usize + bytes.len()].copy_from_slice(&bytes);
            let net = &mut self.nets[drv.net as usize];
            if !net.dirty {
                net.dirty = true;
                dirty.push(drv.net as usize);
            }
        }
        let mut new = vec![];
        for i in dirty {
            let (cur, prev) = self.net_bytes(i);
            let net = &self.nets[i];
            new.clear();
            new.extend_from_slice(cur);
            for (b, out) in new.iter_mut().enumerate() {
                let mut driven = net.drivers.iter().map(|&d| &self.drivers[d as usize]).filter(|d| d.mask[b]);
                if let Some(first) = driven.next() {
                    *out = first.val[b];
                    if net.resolved {
                        *out = driven.fold(*out, |acc, d| RESOLVE[acc as usize * 9 + d.val[b] as usize]);
                    }
                }
            }
            self.nets[i].dirty = false;
            if new[..] == cur[..] {
                continue;
            }
            prev.copy_from_slice(cur);
            cur.copy_from_slice(&new);
            self.nets[i].stamp = self.cycle;
            self.dump(i);
            for &w in &self.nets[i].waits {
                let wait = &self.waits[w as usize];
                let proc = &mut self.procs[wait.proc as usize];
                let changed = |&(n, off, len): &(u32, u32, u32)| {
                    let r = off as usize..(off + len) as usize;
                    n as usize == i && cur[r.clone()] != prev[r]
                };
                if proc.waiting == w && !proc.queued && wait.sens.iter().any(changed) {
                    proc.queued = true;
                    self.runnable.push(wait.proc);
                }
            }
        }
    }

    fn run_procs(&mut self) {
        for p in std::mem::take(&mut self.runnable) {
            let proc = &mut self.procs[p as usize];
            proc.queued = false;
            proc.waiting = NONE;
            self.cur_proc = p;
            let (func, state) = (proc.func, proc.state);
            // SAFETY: `func` is a finalized process function of this signature.
            let next = unsafe { std::mem::transmute::<usize, extern "C" fn(i64) -> i64>(func)(state) };
            let proc = &mut self.procs[p as usize];
            proc.state = next;
            proc.timed_out = false;
            if self.finished {
                break;
            }
        }
    }

    pub fn transcript(&self, text: &str) {
        for line in text.lines() {
            println!("# {line}");
        }
    }

    fn fatal(&mut self, text: &str) -> ! {
        let process = self.procs.get(self.cur_proc as usize).map_or("(elaboration)", |p| p.path.as_str());
        self.transcript(&format!("** Fatal: {text}\n   Time: {}  Process: {process}", fmt_time(self.now)));
        if let Some(w) = &mut self.vcd {
            let _ = w.flush();
        }
        std::process::exit(3)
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
static RESOLVE: [u8; 81] =
    table(b"UUUUUUUUU UXXXXXXXX UX0X0000X UXX11111X UX01ZWLHX UX01WWWWX UX01LWLWX UX01HWWHX UXXXXXXXX");
pub static AND: [u8; 81] =
    table(b"UU0UUU0UU UX0XXX0XX 000000000 UX01XX01X UX0XXX0XX UX0XXX0XX 000000000 UX01XX01X UX0XXX0XX");
pub static OR: [u8; 81] =
    table(b"UUU1UUU1U UXX1XXX1X UX01XX01X 111111111 UXX1XXX1X UXX1XXX1X UX01XX01X 111111111 UXX1XXX1X");
pub static XOR: [u8; 81] =
    table(b"UUUUUUUUU UXXXXXXXX UX01XX01X UX10XX10X UXXXXXXXX UXXXXXXXX UX01XX01X UX10XX10X UXXXXXXXX");
pub static NAND: [u8; 81] = negate(AND);
pub static NOR: [u8; 81] = negate(OR);
pub static XNOR: [u8; 81] = negate(XOR);

// Helpers called by compiled code. Every argument and result is an i64.

/// Schedules `len` bytes at `src` on a driver. `flags`: 1 transport, 2 keep
/// the transactions already scheduled (a later element of one waveform).
pub extern "C" fn rt_assign(drv: i64, off: i64, src: i64, len: i64, delay: i64, flags: i64) -> i64 {
    let k = k();
    let at = k.now + delay.max(0) as u64;
    let d = &mut k.drivers[drv as usize];
    if flags & 2 == 0 {
        // shortcut: a pending transaction that overlaps the assigned bytes is dropped whole, and
        // an inertial assignment rejects every earlier pulse; upgrade with per-element waveforms
        // and the LRM's same-value rule when a design depends on either.
        let overlaps = |p: &(u64, u32, Vec<u8>)| (p.1 as i64) < off + len && off < p.1 as i64 + p.2.len() as i64;
        d.pending.retain(|p| !overlaps(p) || (flags & 1 != 0 && p.0 < at));
    }
    // SAFETY: compiled code passes a buffer of `len` bytes.
    let value = unsafe { bytes(src, len) }.to_vec();
    if delay <= 0 {
        k.delta_q.push((drv as u32, off as u32, value));
    } else {
        d.pending.push_back((at, off as u32, value));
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
            k.timed.push(Reverse((k.now + timeout as u64, k.seq, Ev::Proc(p, proc.token))));
        }
    }
    0
}

pub extern "C" fn rt_timed_out() -> i64 {
    let k = k();
    k.procs[k.cur_proc as usize].timed_out as i64
}

pub extern "C" fn rt_event(net: i64, off: i64, len: i64) -> i64 {
    let k = k();
    let (cur, prev) = k.net_bytes(net as usize);
    let r = off as usize..(off + len) as usize;
    (k.nets[net as usize].stamp == k.cycle && cur[r.clone()] != prev[r]) as i64
}

/// `rising_edge` (`rising` 1) or `falling_edge` (0) of a std_ulogic.
pub extern "C" fn rt_edge(net: i64, off: i64, rising: i64) -> i64 {
    let k = k();
    let (cur, prev) = k.net_bytes(net as usize);
    let x01 = |b: u8| match b {
        2 | 6 => 0,
        3 | 7 => 1,
        _ => 2,
    };
    let (new, old) = (x01(cur[off as usize]), x01(prev[off as usize]));
    (k.nets[net as usize].stamp == k.cycle && new == rising && old == 1 - rising) as i64
}

pub extern "C" fn rt_now() -> i64 {
    k().now as i64
}

pub extern "C" fn rt_finish() -> i64 {
    let k = k();
    k.transcript(&format!("** Note: finish called\n   Time: {}  Process: {}", fmt_time(k.now), k.procs[k.cur_proc as usize].path));
    k.finished = true;
    0
}

pub extern "C" fn rt_msg_str(p: i64, len: i64) -> i64 {
    // SAFETY: compiled code passes a buffer of `len` bytes.
    k().msg.extend(unsafe { bytes(p, len) }.iter().map(|&b| b as char));
    0
}

pub extern "C" fn rt_msg_int(v: i64) -> i64 {
    k().msg.push_str(&v.to_string());
    0
}

pub extern "C" fn rt_msg_time(v: i64) -> i64 {
    k().msg.push_str(&fmt_time(v as u64));
    0
}

pub extern "C" fn rt_msg_enum(v: i64, table: i64) -> i64 {
    let k = k();
    let name = k.enums[table as usize].get(v as usize).cloned().unwrap_or_default();
    k.msg.push_str(&name);
    0
}

/// A std_ulogic vector, as `to_string` (`hex` 0) or `to_hstring` (1).
pub extern "C" fn rt_msg_vec(p: i64, len: i64, hex: i64) -> i64 {
    // SAFETY: compiled code passes a buffer of `len` bytes.
    let v = unsafe { bytes(p, len) };
    let bit = |b: &u8| b"UX01ZWLH-"[*b as usize % 9] as char;
    if hex == 0 {
        k().msg.extend(v.iter().map(bit));
        return 0;
    }
    let mut padded = vec![2u8; (4 - v.len() % 4) % 4];
    padded.extend_from_slice(v);
    for nibble in padded.chunks(4) {
        let c = match decode(nibble, false) {
            Some(n) => char::from_digit(n as u32, 16).unwrap().to_ascii_uppercase(),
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
    let path = &k.procs[k.cur_proc as usize].path;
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

pub extern "C" fn rt_nonzero(v: i64, loc: i64) -> i64 {
    if v == 0 {
        let k = k();
        let loc = k.locs[loc as usize].clone();
        k.fatal(&format!("division by zero at {loc}"));
    }
    v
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

// numeric_std. The leftmost element is the most significant bit.
// shortcut: arithmetic goes through i128, so operands are limited to 127 bits; upgrade to
// limb arithmetic when a design needs wider vectors.

fn decode(v: &[u8], signed: bool) -> Option<i128> {
    if v.len() > 127 {
        k().fatal("numeric_std operand wider than 127 bits is not supported yet");
    }
    let mut n: i128 = 0;
    for (i, &b) in v.iter().enumerate() {
        let bit = match b {
            2 | 6 => 0,
            3 | 7 => 1,
            _ => return None,
        };
        n = if i == 0 && signed { -bit } else { (n << 1) | bit };
    }
    Some(n)
}

fn encode(dst: &mut [u8], n: i128) {
    let len = dst.len();
    for (i, d) in dst.iter_mut().enumerate() {
        let shift = len - 1 - i;
        *d = if shift < 128 && (n >> shift) & 1 == 1 { 3 } else { 2 };
    }
}

/// An operand: `kind` 0 unsigned vector, 1 signed vector, 2 integer (in `p`).
unsafe fn operand(p: i64, len: i64, kind: i64) -> Option<i128> {
    match kind {
        2 => Some(p as i128),
        // SAFETY: the caller passes a buffer of `len` bytes for a vector.
        _ => decode(unsafe { bytes(p, len) }, kind == 1),
    }
}

/// `op`: 0 + 1 - 2 * 3 / 4 rem 5 mod.
#[allow(clippy::too_many_arguments)]
pub extern "C" fn rt_num_bin(op: i64, dst: i64, dlen: i64, a: i64, alen: i64, akind: i64, b: i64, blen: i64, bkind: i64) -> i64 {
    // SAFETY: compiled code passes buffers of the given lengths.
    let (dst, a, b) = unsafe { (bytes_mut(dst, dlen), operand(a, alen, akind), operand(b, blen, bkind)) };
    let (Some(a), Some(b)) = (a, b) else {
        dst.fill(1);
        return 0;
    };
    if op >= 3 && b == 0 {
        k().fatal("numeric_std: division by zero");
    }
    let r = match op {
        0 => a + b,
        1 => a - b,
        2 => a.wrapping_mul(b),
        3 => a / b,
        4 => a % b,
        _ => ((a % b) + b) % b,
    };
    encode(dst, r);
    0
}

/// `op`: 0 = 1 /= 2 < 3 <= 4 > 5 >=. A metavalue makes every comparison false, but `/=` true.
pub extern "C" fn rt_num_cmp(op: i64, a: i64, alen: i64, akind: i64, b: i64, blen: i64, bkind: i64) -> i64 {
    // SAFETY: compiled code passes buffers of the given lengths.
    let (a, b) = unsafe { (operand(a, alen, akind), operand(b, blen, bkind)) };
    let (Some(a), Some(b)) = (a, b) else { return (op == 1) as i64 };
    [a == b, a != b, a < b, a <= b, a > b, a >= b][op as usize] as i64
}

pub extern "C" fn rt_num_to_int(a: i64, len: i64, signed: i64) -> i64 {
    // SAFETY: compiled code passes a buffer of `len` bytes.
    decode(unsafe { bytes(a, len) }, signed != 0).unwrap_or(0) as i64
}

pub extern "C" fn rt_num_from_int(dst: i64, dlen: i64, v: i64) -> i64 {
    // SAFETY: compiled code passes a buffer of `dlen` bytes.
    encode(unsafe { bytes_mut(dst, dlen) }, v as i128);
    0
}

pub extern "C" fn rt_num_resize(dst: i64, dlen: i64, a: i64, alen: i64, signed: i64) -> i64 {
    // SAFETY: compiled code passes buffers of the given lengths.
    let (dst, a) = unsafe { (bytes_mut(dst, dlen), bytes(a, alen)) };
    let sign = signed != 0 && !a.is_empty();
    dst.fill(if sign { a[0] } else { 2 });
    // A signed result keeps the sign bit and the rightmost bits.
    let keep = a.len().min(dst.len() - (sign && dst.len() < a.len()) as usize);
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
    if op == 0 {
        dst.fill(2);
        dst[..a.len() - n].copy_from_slice(&a[n..]);
    } else {
        dst.fill(if signed != 0 && !a.is_empty() { a[0] } else { 2 });
        dst[n..].copy_from_slice(&a[..a.len() - n]);
    }
    0
}

pub extern "C" fn rt_pow(a: i64, b: i64) -> i64 {
    a.wrapping_pow(b.max(0) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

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
