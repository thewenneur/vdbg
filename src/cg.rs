//! Elaboration and code generation: walks the design from the top entity
//! and compiles every process of every instance to native code.
//!
//! vfl supplies the syntax tree and what each name refers to. Everything
//! here is done per instance, after generics are known, so array bounds are
//! constants in the generated code.
//!
//! shortcut: each instance gets its own code, with object addresses baked
//! in; share code between instances (and cache it on disk) when compile time
//! or code size of a large design calls for it.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::types::{I8, I16, I32, I64};
use cranelift_codegen::ir::{
    AbiParam, Block, InstBuilder, MemFlags, Signature, StackSlotData, StackSlotKind, Value,
};
use cranelift_codegen::isa::CallConv;
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{FuncId, Module, default_libcall_names};
use vfl_sema::{Analysis, Decl, DeclId, DeclKind, FileId, Reference, Target, TypeDef, UnitId};
use vfl_syntax::{SyntaxKind as K, SyntaxNode, SyntaxToken, identifier_key};

use crate::rt::{self, Kernel, Kind, NONE};

mod vl;
pub(crate) use vl::DEFINE_FILE;

pub type R<T> = Result<T, String>;

const UNCONSTRAINED: u32 = u32::MAX;

/// An integer as the code keeps one, when its type does not matter.
const WORD: Ty = Ty::Int(0, i64::MAX);
const TIME: Ty = Ty::Time(i64::MIN, i64::MAX);
/// `real`, which starts from the lowest number.
const REAL: Ty = Ty::Real(f64::MIN.to_bits() as i64, f64::MAX.to_bits() as i64);
/// An integer of any value: the result of a computation.
const WIDE: Ty = Ty::Int(i64::MIN, i64::MAX);

#[derive(Clone, Debug)]
enum Ty {
    /// An enumeration type, by its declaration. One byte: the position. With the
    /// positions of the bounds of the subtype (the left one is the default value; 0 and
    /// 255 without a range), which do not make another type.
    Enum(DeclId, u8, u8),
    /// An integer type, with the left bound of the subtype (the default value) and its
    /// right bound. Two of them are the same type when their left bounds are.
    Int(i64, i64),
    /// Femtoseconds. With the bounds of the subtype (the left one is the default value),
    /// which do not make another type.
    Time(i64, i64),
    /// A floating point number: the bits of an `f64`. With the bits of the bounds of the
    /// subtype (the left one is the default value), which do not make another type.
    Real(i64, i64),
    Arr(Rc<Arr>),
    Rec(Rc<Rec>),
    /// A text file: a handle, 0 when closed.
    File,
    /// An access type, by its declaration: the address of the object, 0 for `null`.
    Acc(DeclId),
    /// A protected type, by its declaration. Its objects are not values: see `Obj::Prot`.
    Prot(DeclId),
}

#[derive(Debug, PartialEq)]
struct Rec {
    base: DeclId,
    /// Name, byte offset and type of each element.
    fields: Vec<(String, u32, Ty)>,
}

#[derive(Clone, Debug, PartialEq)]
struct Arr {
    base: DeclId,
    elem: Ty,
    left: i64,
    down: bool,
    len: u32,
    /// Not 0 when the code computes the bounds: the address of two integers, the left bound
    /// and the length. `left` and `len` then say nothing.
    dynamic: usize,
}

/// How many times a size that only the running code knows was asked for as a number.
/// Code that takes sizes as numbers is not right for such a value: `function` refuses it.
static UNSIZED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

impl Ty {
    fn size(&self) -> u32 {
        match self {
            Ty::Enum(..) => 1,
            Ty::Int(..) | Ty::Time(..) | Ty::Real(..) | Ty::File | Ty::Acc(_) | Ty::Prot(_) => 8,
            Ty::Arr(a) if a.dynamic != 0 => {
                UNSIZED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                // For whoever adds the missing support: where the size was asked for.
                if std::env::var_os("VDBG_UNSIZED").is_some() {
                    eprintln!("{}", std::backtrace::Backtrace::force_capture());
                }
                a.elem.size()
            }
            Ty::Arr(a) => a.len * a.elem.size(),
            Ty::Rec(r) => r.fields.iter().map(|(_, _, t)| t.size()).sum(),
        }
    }

    /// An array whose size only the running code knows.
    fn dynamic(&self) -> bool {
        matches!(self, Ty::Arr(a) if a.dynamic != 0)
    }

    /// The size when it is known, else 0.
    fn extent(&self) -> u32 {
        if self.dynamic() { 0 } else { self.size() }
    }

    fn arr(&self) -> Option<&Arr> {
        match self {
            Ty::Arr(a) => Some(a),
            _ => None,
        }
    }

    /// An array or a record: handled by address.
    fn composite(&self) -> bool {
        matches!(self, Ty::Arr(_) | Ty::Rec(_))
    }

    fn constrained(&self) -> bool {
        match self {
            Ty::Arr(a) => a.len != UNCONSTRAINED,
            Ty::Rec(r) => r.fields.iter().all(|(_, _, t)| t.constrained()),
            _ => true,
        }
    }

    fn default_init(&self, buf: &mut [u8]) {
        match self {
            Ty::Enum(_, left, _) => buf[0] = *left,
            Ty::Int(left, _) => buf.copy_from_slice(&left.to_le_bytes()),
            Ty::Time(left, _) => buf.copy_from_slice(&left.to_le_bytes()),
            Ty::File | Ty::Acc(_) | Ty::Prot(_) => buf.fill(0),
            Ty::Real(left, _) => buf.copy_from_slice(&left.to_le_bytes()),
            Ty::Arr(a) => buf
                .chunks_mut(a.elem.size().max(1) as usize)
                .for_each(|c| a.elem.default_init(c)),
            Ty::Rec(r) => r.fields.iter().for_each(|(_, off, t)| {
                t.default_init(&mut buf[*off as usize..(*off + t.size()) as usize])
            }),
        }
    }
}

impl PartialEq for Ty {
    fn eq(&self, other: &Ty) -> bool {
        match (self, other) {
            (Ty::Enum(a, ..), Ty::Enum(b, ..))
            | (Ty::Acc(a), Ty::Acc(b))
            | (Ty::Prot(a), Ty::Prot(b)) => a == b,
            // As before a subtype kept its right bound.
            (Ty::Int(a, _), Ty::Int(b, _)) => a == b,
            (Ty::Time(..), Ty::Time(..)) | (Ty::Real(..), Ty::Real(..)) | (Ty::File, Ty::File) => {
                true
            }
            (Ty::Arr(a), Ty::Arr(b)) => a == b,
            (Ty::Rec(a), Ty::Rec(b)) => a == b,
            _ => false,
        }
    }
}

impl Arr {
    fn right(&self) -> i64 {
        let span = self.len as i64 - 1;
        if self.down {
            self.left - span
        } else {
            self.left + span
        }
    }

    fn with(&self, left: i64, down: bool, len: u32) -> Ty {
        Ty::Arr(Rc::new(Arr {
            base: self.base,
            elem: self.elem.clone(),
            left,
            down,
            len,
            dynamic: 0,
        }))
    }

    /// This array type with the bounds of `other`, as a type conversion gives.
    fn like(&self, other: &Arr) -> Ty {
        Ty::Arr(Rc::new(Arr {
            base: self.base,
            elem: self.elem.clone(),
            ..*other
        }))
    }
}

/// A value: known at compile time, or computed by the code. An array is
/// the address of its bytes.
#[derive(Clone, Copy, Debug)]
enum V {
    K(i64),
    S(Value),
}

#[derive(Clone)]
enum Obj {
    Const(i64, Ty),
    /// A variable, or a constant that is not a scalar: its address.
    Mem(usize, Ty),
    /// An `out` or `inout` parameter: the address of the actual, computed by the calling code.
    At(V, Ty),
    /// As `At`, with the address kept in memory (at this address): for a parameter of a
    /// procedure that waits, since no value of the code survives a wait.
    Via(usize, Ty),
    Sig {
        net: u32,
        off: u32,
        ty: Ty,
    },
    /// An object of a protected type: the variables of its body, which the code of its
    /// subprograms uses while it is compiled for a call on this object.
    Prot(Members),
}

/// Where a name's value lives.
struct Place {
    sig: Option<u32>,
    addr: V,
    /// The byte offset in the net, for a signal.
    noff: V,
    ty: Ty,
    konst: Option<i64>,
    /// The bytes of the net that the longest static prefix of the name covers,
    /// offset and length: what a driver or a sensitivity list is for.
    fixed: (u32, u32),
    /// In a constant whose value was computed at elaboration: its elements can be read now.
    frozen: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Cls {
    Bool,
    Bit,
    Logic,
    Enum,
    Int,
    Time,
    Real,
    LVec,
    Uns,
    Sgn,
    /// The unsigned and signed of numeric_bit: bits, not std_ulogic.
    BUns,
    BSgn,
    Str,
    Arr,
}

/// The packages of ieee that are compiled from their own bodies, as those of a design are:
/// nothing of them is built in.
const SOURCED: [&str; 6] = [
    "math_complex",
    "fixed_float_types",
    "fixed_generic_pkg",
    "fixed_pkg",
    "float_generic_pkg",
    "float_pkg",
];

#[derive(Clone, Copy, PartialEq)]
enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Mod,
    And,
    Or,
    Xor,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

pub struct Design {
    pub k: Box<Kernel>,
    /// Owns the compiled code, which `drop` frees.
    module: Option<JITModule>,
}

impl Drop for Design {
    fn drop(&mut self) {
        // The kernel goes first: it holds the addresses of the code.
        *self.k = Default::default();
        if let Some(module) = self.module.take() {
            // SAFETY: none of this code runs any more. A run that waits in it at a
            // breakpoint keeps its design for ever (`Session::unload`), and one that a fatal
            // error stopped never goes on.
            unsafe { module.free_memory() };
        }
    }
}

struct Cx<'a> {
    an: &'a Analysis,
    roots: Vec<SyntaxNode>,
    decl_at: HashMap<(FileId, u32), DeclId>,
    ref_at: HashMap<(FileId, u32), &'a Reference>,
    k: Box<Kernel>,
    module: JITModule,
    call_conv: CallConv,
    scope: HashMap<DeclId, Obj>,
    file: FileId,
    path: String,
    /// The histories kept for the attributes of signals: by net, offset, bytes, the delay of
    /// 'delayed and whether it is 'transaction; the track and the net made.
    tracks: HashMap<TrackKey, (u32, u32)>,
    /// For 'instance_name: `entity(architecture)` of each instance, by its path.
    insts: HashMap<String, String>,
    funcs: Vec<(FuncId, u32)>,
    /// The compiled resolution functions of the design, by declaration: the function and
    /// the kernel memory it exchanges values through.
    resolver_fns: HashMap<DeclId, (FuncId, usize)>,
    /// The elements they resolve: function, net, byte offset, size, memory.
    resolvers: Vec<(FuncId, u32, usize, usize, usize)>,
    enum_tables: HashMap<DeclId, u32>,
    /// Package constants, computed at their first use.
    /// The objects of packages; those of a generic package are kept for each instance.
    globals: HashMap<(Option<DeclId>, DeclId), Obj>,
    /// The generic packages: the unit of each, by the file and place of its declaration
    /// and of its body.
    generic_pkgs: HashMap<(FileId, usize), UnitId>,
    /// The body of each subprogram that was looked for.
    bodies: std::cell::RefCell<HashMap<DeclId, R<(FileId, SyntaxNode)>>>,
    /// The instance whose code is being compiled, for each generic package.
    cur_inst: HashMap<UnitId, DeclId>,
    /// What the generic map of an instance of a package gives.
    inst_maps: HashMap<DeclId, Rc<HashMap<String, Obj>>>,
    /// The instances of the generic packages, found once.
    instances: Option<Rc<Vec<(DeclId, UnitId)>>>,
    /// What each instance of a generic package gives to a generic that is a subprogram:
    /// the subprograms that the actual names.
    inst_subs: std::cell::RefCell<HashMap<(DeclId, DeclId), Vec<DeclId>>>,
    /// The generic package and the instance of the last type that a name gave through
    /// one: an object of a protected type made next is of that instance.
    last_inst: Option<(UnitId, DeclId)>,
    /// The instance of the generic package that declares the type of a protected object,
    /// by the address of its members.
    prot_inst: HashMap<usize, (UnitId, DeclId)>,
    /// The package variables of a protected type being made, each with its level in
    /// `partial`: the members that each protected object under construction has so far.
    /// How many scratch functions are being compiled, one inside the other.
    scratches: usize,
    /// The protected objects whose methods are being compiled, innermost last.
    objects: Vec<usize>,
    /// The subprograms that cannot be compiled apart (they wait, or take a signal).
    inline: HashSet<((u32, FileId, vfl_syntax::TextRange), Owner)>,
    /// The depth in scratch functions of each subprogram being compiled apart, and the
    /// code of those that wait for the others of their depth.
    compiling: Vec<usize>,
    deferred: Vec<(usize, FuncId, cranelift_codegen::Context)>,
    /// Whether a process being compiled is only queued: the queue is compiled on several
    /// threads at the end, since nothing calls a process before the run.
    queue: bool,
    queued: Vec<(FuncId, cranelift_codegen::Context)>,
    /// The result type that the context of the function call being resolved wants.
    wanted: Option<Ty>,
    /// The type of every target of the aggregate a call's result is spread over.
    wanted_elem: Option<Ty>,
    /// Set while `untyped` asks whether a text has a known length: a text function of
    /// the packages is then no value, so that a text given to a procedure that waits is
    /// still built where it is used (a value of a computed size does not outlive a wait).
    texts_only: bool,
    /// For the bounds of an array reached through an access value (the address of its
    /// bounds): where the code notes that it was allocated with a descending range.
    derefs: HashMap<usize, usize>,
    making: Vec<(DeclId, usize)>,
    partial: Vec<Vec<(DeclId, Obj)>>,
    /// Objects in memory whose value is only known when the simulation runs.
    vars: HashSet<DeclId>,
    /// While code that must run at elaboration is compiled: what it declares itself, and
    /// whether it read something whose value is only known when the simulation runs.
    probe: Option<(HashSet<DeclId>, bool)>,
    /// String parameters given a text of run-time length: the actual, written out where the parameter is.
    texts: HashMap<DeclId, (FileId, SyntaxNode)>,
    /// Subprograms compiled apart, for calls of themselves that the running code decides.
    apart: Vec<Apart>,
    /// The values that `-g` gives to the generics of the top, as written.
    given: HashMap<String, String>,
    /// Those that some generic took.
    given_used: HashSet<String>,
    /// While an operator or a function of `numeric_std_unsigned`, `std_logic_unsigned`
    /// or `std_logic_signed` is compiled: what a `std_logic_vector` is for it.
    vec_as: Option<(bool, Cls)>,
    /// The block configuration that applies to the architecture being elaborated, and the
    /// one for the instance about to be.
    config: Option<(FileId, SyntaxNode)>,
    next_config: Option<(FileId, SyntaxNode)>,
    /// The functions of the implicit signals that follow an expression, and the nets
    /// each one reads.
    implied: Vec<(FuncId, Vec<u32>)>,
    /// The guard of the innermost guarded block: its condition, the net of the signal
    /// GUARD and the file.
    guard: Option<(SyntaxNode, u32, FileId)>,
    /// `inout` ports with conversions: the signal the instance sees, to the one it drives.
    split: HashMap<u32, u32>,
    /// While the maps of a binding are read: the generics and ports of its component.
    /// Those given with `-G`: they also replace the value of a generic map.
    forced: HashSet<String>,
    /// For each process compiled for debugging: where it counts the subprogram calls it is in.
    depths: HashMap<u32, usize>,
    vl: vl::State,
    boolean: DeclId,
    bit: DeclId,
    string: DeclId,
    /// The formals of calls being expanded that are given part by part: the association
    /// that stands for the formal, and the variable of the call site.
    parts: HashMap<vfl_syntax::TextRange, usize>,
    /// The time of the disconnection specification of each guarded signal, by net;
    /// under `NONE`, the one of `others` or `all`.
    disconnects: HashMap<u32, i64>,
    bit_vector: DeclId,
    character: DeclId,
}

/// The depth at which a subprogram that calls itself with something new each time stops
/// being expanded in itself.
const RUNAWAY: usize = 4;

/// A subprogram compiled as a function of its own, for one process and one set of facts
/// about its parameters. Its parameters and its result are in memory.
#[derive(Clone)]
struct Apart {
    key: (u32, FileId, vfl_syntax::TextRange),
    facts: Vec<(Option<Ty>, Option<i64>)>,
    id: FuncId,
    /// The kernel's number for the memory of one call.
    frame: usize,
    /// For each parameter that is not a constant: its address, its type, and whether the
    /// subprogram gives it a value (`out`, `inout`).
    slots: Vec<Option<(usize, Ty, bool)>>,
    result: Option<(usize, Ty)>,
    /// While its body is compiled: how many scratch functions are being compiled around
    /// it. Code that runs at once, in a scratch function inside, cannot call it yet.
    pending: Option<usize>,
    owner: Owner,
}

/// What the names of a subprogram body stand for besides its parameters: the protected
/// object of a method (the address of its first variable) and the instances of the
/// generic packages around.
type Owner = (usize, Vec<(UnitId, DeclId)>);

/// The number of instructions of a function past which the calls it makes are no longer
/// expanded in it.
const BUDGET: usize = 20_000;

type Formal = (SyntaxToken, SyntaxNode);
/// A subprogram that fits a call: file, body, formals, the actual of each, and their types.
type Candidate = (
    FileId,
    SyntaxNode,
    Vec<Formal>,
    Vec<Option<SyntaxNode>>,
    Vec<Ty>,
);

/// The name of the subprogram with this body.
fn sub_name(body: &SyntaxNode) -> String {
    let spec = body.children().next();
    let name = spec.and_then(|s| {
        s.descendants_with_tokens()
            .filter_map(|e| e.into_token())
            .find(|t| matches!(t.kind(), K::IDENT | K::EXT_IDENT | K::STRING_LITERAL))
    });
    name.map_or(String::new(), |t| identifier_key(t.text()).to_string())
}

/// A subprogram whose body is being expanded at a call.
struct Frame {
    /// The name of the subprogram, and the statement that called it (`rt::APART` when the
    /// body is compiled apart).
    name: String,
    call: u32,
    file: FileId,
    body: vfl_syntax::TextRange,
    exit: Block,
    /// The declared result type of a function.
    ret: Option<Ty>,
    /// Where `return` stores the result, once its type is known.
    result: Option<(usize, Ty)>,
    /// A later `return` gave another length than the first: its pointer and bounds slots.
    varying: Option<(usize, usize)>,
    /// What elaboration knows of each parameter: its type, and its value when constant.
    facts: Vec<(Option<Ty>, Option<i64>)>,
    /// `return` appends its string to the message buffer instead: the length is free.
    text: bool,
}

struct Fx<'c, 'a, 'b> {
    cx: &'c mut Cx<'a>,
    b: FunctionBuilder<'b>,
    proc: u32,
    /// The chain of expanded calls here, once the kernel has a number for it.
    chain_id: Option<i64>,
    /// Signals read so far: `(net, byte offset, byte length)`.
    reads: Vec<(u32, u32, u32)>,
    drv: HashMap<u32, u32>,
    resumes: Vec<Block>,
    /// The statement asked the kernel for temporary memory: it gives it back at its end.
    temps: bool,
    /// A `return` ran whatever the simulation does: what follows it is not compiled.
    dead: bool,
    /// This function is a subprogram compiled apart: what it returns must outlive it.
    apart: bool,
    loops: Vec<(Option<String>, Block, Block)>,
    /// The statement being compiled, for run-time error messages.
    loc: i64,
    frames: Vec<Frame>,
    /// The call whose string result goes to the message buffer.
    text_call: Option<vfl_syntax::TextRange>,
    /// The object the first parameter of the next expanded call is, instead of its actual.
    passed: Option<Obj>,
    /// The call that `call_fn` found to be an indexed call without arguments, for `place`.
    index_call: Option<vfl_syntax::TextRange>,
    /// In `new t(1 to n)`: the bounds may be computed by the code anywhere.
    heap: bool,
}

fn tokens(n: &SyntaxNode) -> impl Iterator<Item = SyntaxToken> + use<> {
    n.children_with_tokens()
        .filter_map(|e| e.into_token())
        .filter(|t| !t.kind().is_trivia())
}

/// The bounds of a scalar subtype as reals, to compare them; `None` for other types.
fn bounds_f64(ty: &Ty) -> Option<(f64, f64)> {
    match *ty {
        Ty::Int(l, r) | Ty::Time(l, r) => Some((l as f64, r as f64)),
        Ty::Enum(_, l, r) => Some((l as f64, r as f64)),
        Ty::Real(l, r) => Some((f64::from_bits(l as u64), f64::from_bits(r as u64))),
        _ => None,
    }
}

fn has(n: &SyntaxNode, kind: K) -> bool {
    tokens(n).any(|t| t.kind() == kind)
}

fn child(n: &SyntaxNode, kind: K) -> Option<SyntaxNode> {
    n.children().find(|c| c.kind() == kind)
}

/// The child nodes that are not the statement's label.
fn parts(n: &SyntaxNode) -> impl Iterator<Item = SyntaxNode> + use<> {
    n.children().filter(|c| c.kind() != K::LABEL)
}

/// The first node after the token `kind`.
fn after(n: &SyntaxNode, kind: K) -> Option<SyntaxNode> {
    let mut it = n
        .children_with_tokens()
        .skip_while(move |e| e.kind() != kind);
    it.find_map(|e| e.into_node())
}

/// A history that the kernel keeps: net, offset, bytes, delay of 'delayed, 'transaction.
/// The variables of an object of a protected type.
type Members = Rc<Vec<(DeclId, Obj)>>;
type TrackKey = (u32, u32, u32, Option<u64>, bool, Option<(u64, bool)>);

/// For the functions that give the text of a value, how `rt_msg_vec` writes a vector.
fn text_radix(name: &str) -> Option<i64> {
    match name {
        "to_string" | "to_bstring" | "to_binary_string" => Some(0),
        "to_hstring" | "to_hex_string" => Some(1),
        "to_ostring" | "to_octal_string" => Some(2),
        _ => None,
    }
}

fn idents(n: &SyntaxNode) -> impl Iterator<Item = SyntaxToken> + use<> {
    tokens(n).filter(|t| matches!(t.kind(), K::IDENT | K::EXT_IDENT))
}

/// The identifier a simple or selected name ends with.
fn last_ident(n: &SyntaxNode) -> Option<SyntaxToken> {
    // An operator called by its name, `"+"(a, b)`, ends with a string.
    let named = |t: &SyntaxToken| matches!(t.kind(), K::IDENT | K::EXT_IDENT | K::STRING_LITERAL);
    tokens(n).filter(named).last()
}

fn label(n: &SyntaxNode) -> Option<String> {
    child(n, K::LABEL)
        .and_then(|l| idents(&l).next())
        .map(|t| identifier_key(t.text()))
}

/// The actual of each association of a call, generic map or port map.
fn args(n: &SyntaxNode) -> Vec<SyntaxNode> {
    let Some(list) = child(n, K::ASSOCIATION_LIST) else {
        return vec![];
    };
    list.children()
        .filter_map(|e| e.children().last())
        .collect()
}

/// The association elements of a call.
fn elements(call: &SyntaxNode) -> Vec<SyntaxNode> {
    child(call, K::ASSOCIATION_LIST)
        .map(|l| l.children().collect())
        .unwrap_or_default()
}

/// Whether an association of a call gives a part of a formal: `p(1) => a`.
fn part_of_formal(e: &SyntaxNode) -> bool {
    has(e, K::ARROW)
        && e.parent().is_some_and(|p| p.kind() == K::ASSOCIATION_LIST)
        && e.children().next().is_some_and(|f| f.kind() != K::NAME)
}

/// A subprogram specification, to match a declaration with its body.
fn spec_key(subprogram: &SyntaxNode) -> String {
    // Its words without the comments, which a body need not repeat.
    let words = (subprogram.children().next().into_iter())
        .flat_map(|s| s.descendants_with_tokens())
        .filter_map(|e| e.into_token())
        .filter(|t| !t.kind().is_trivia());
    words.map(|t| t.text().to_ascii_lowercase()).collect()
}

/// Whether the choices of an element of an aggregate are every element: `others`, or
/// `x'range`.
// shortcut: `x'range` is taken for the range of the array the aggregate makes, as in
// `v := (v'range => '0')`; read its bounds when a design means a part by it.
fn whole(choices: &SyntaxNode) -> bool {
    let ranged = |c: SyntaxNode| {
        let attribute = tokens(&c).last().map(|t| t.text().to_ascii_lowercase());
        c.kind() == K::ATTRIBUTE_NAME
            && matches!(attribute.as_deref(), Some("range" | "reverse_range"))
    };
    has(choices, K::OTHERS_KW)
        || choices.children().count() == 1 && choices.children().next().is_some_and(ranged)
}

/// Expressions whose type comes from where they are used.
/// Whether the subprogram with this body may wait: a procedure that waits, or calls one.
fn may_wait(body: &SyntaxNode) -> bool {
    body.children()
        .next()
        .is_some_and(|spec| spec.kind() == K::PROCEDURE_SPEC)
        && body
            .descendants()
            .any(|c| matches!(c.kind(), K::WAIT_STMT | K::PROCEDURE_CALL_STMT))
}

fn needs_ctx(n: &SyntaxNode) -> bool {
    match n.kind() {
        K::AGGREGATE => true,
        K::PAREN_EXPR => n.children().next().is_some_and(|c| needs_ctx(&c)),
        K::LITERAL => tokens(n).any(|t| {
            matches!(
                t.kind(),
                K::CHAR_LITERAL | K::STRING_LITERAL | K::BIT_STRING_LITERAL | K::NULL_KW
            )
        }),
        K::ALLOCATOR => true,
        _ => false,
    }
}

fn unit_factor(name: &str) -> Option<i64> {
    Some(match name {
        "fs" => 1,
        "ps" => 1_000,
        "ns" => 1_000_000,
        "us" => 1_000_000_000,
        "ms" => 1_000_000_000_000,
        "sec" => 1_000_000_000_000_000,
        "min" => 60_000_000_000_000_000,
        "hr" => 3_600_000_000_000_000_000,
        _ => return None,
    })
}

fn fold(op: Op, x: i64, y: i64) -> i64 {
    match op {
        Op::Add => x.wrapping_add(y),
        Op::Sub => x.wrapping_sub(y),
        Op::Mul => x.wrapping_mul(y),
        Op::Div => x.wrapping_div(y),
        Op::Rem => x.wrapping_rem(y),
        Op::Mod => x.wrapping_rem(y).wrapping_add(y).wrapping_rem(y),
        Op::And => x & y,
        Op::Or => x | y,
        Op::Xor => x ^ y,
        Op::Eq => (x == y) as i64,
        Op::Ne => (x != y) as i64,
        Op::Lt => (x < y) as i64,
        Op::Le => (x <= y) as i64,
        Op::Gt => (x > y) as i64,
        Op::Ge => (x >= y) as i64,
    }
}

impl<'a> Cx<'a> {
    fn decl(&self, d: DeclId) -> R<&'a Decl> {
        self.an
            .decl(d)
            .ok_or_else(|| "internal: unknown declaration".to_string())
    }

    /// The name of a declaration of the `std` or `ieee` library.
    fn std_name(&self, d: DeclId) -> Option<&'a str> {
        let unit = self.an.units().get(d.unit as usize)?;
        (matches!(unit.library.as_str(), "std" | "ieee") && !SOURCED.contains(&unit.name.as_str()))
            .then(|| self.an.decl(d).map(|d| d.name.as_str()))?
    }

    fn cls(&self, ty: &Ty) -> Cls {
        match ty {
            Ty::Int(..) => Cls::Int,
            Ty::Time(..) => Cls::Time,
            Ty::Real(..) => Cls::Real,
            Ty::Enum(d, ..) => match self.std_name(*d) {
                Some("boolean") => Cls::Bool,
                Some("bit") => Cls::Bit,
                Some("std_ulogic") => Cls::Logic,
                _ => Cls::Enum,
            },
            Ty::Rec(_) | Ty::File | Ty::Prot(_) => Cls::Arr,
            // An address: compared as a number.
            Ty::Acc(_) => Cls::Int,
            Ty::Arr(a) => match self.std_name(a.base) {
                Some("std_ulogic_vector" | "std_logic_vector") => match self.vec_as {
                    Some((false, c)) => c,
                    _ => Cls::LVec,
                },
                Some("bit_vector") => match self.vec_as {
                    Some((true, c)) => c,
                    _ => Cls::Arr,
                },
                Some("unresolved_unsigned" | "unsigned") => match self.cls(&a.elem) {
                    Cls::Bit => Cls::BUns,
                    _ => Cls::Uns,
                },
                Some("unresolved_signed" | "signed") => match self.cls(&a.elem) {
                    Cls::Bit => Cls::BSgn,
                    _ => Cls::Sgn,
                },
                Some("string") => Cls::Str,
                _ => Cls::Arr,
            },
        }
    }

    /// Binds a name; `variable` when its value is only known when the simulation runs.
    /// Once no subprogram is being compiled apart at this depth of scratch functions:
    /// those that were are given to the module, and code that runs at once may call them.
    fn settle(&mut self, level: usize) -> R<()> {
        if self.compiling.contains(&level) {
            return Ok(());
        }
        let (ready, later) =
            (std::mem::take(&mut self.deferred).into_iter()).partition(|d| d.0 == level);
        self.deferred = later;
        for (_, id, mut ctx) in ready {
            self.module
                .define_function(id, &mut ctx)
                .map_err(|e| format!("internal: code generation failed: {e:?}"))?;
        }
        for a in &mut self.apart {
            a.pending.take_if(|p| *p == level);
        }
        Ok(())
    }

    fn define(&mut self, d: DeclId, obj: Obj, variable: bool) {
        if variable {
            self.vars.insert(d);
        } else {
            self.vars.remove(&d);
        }
        if let Some((local, _)) = &mut self.probe {
            local.insert(d);
        }
        self.scope.insert(d, obj);
    }

    fn literals(&self, d: DeclId) -> R<&'a [String]> {
        match self.decl(d)?.type_def.as_deref() {
            Some(TypeDef::Enum(lits)) => Ok(lits),
            _ => Err("internal: not an enumeration type".into()),
        }
    }

    fn enum_table(&mut self, d: DeclId) -> R<u32> {
        if let Some(&t) = self.enum_tables.get(&d) {
            return Ok(t);
        }
        self.k.enums.push(self.literals(d)?.to_vec());
        self.enum_tables.insert(d, self.k.enums.len() as u32 - 1);
        Ok(self.k.enums.len() as u32 - 1)
    }

    fn new_net(&mut self, name: String, ty: &Ty) -> R<u32> {
        let mut scalar = ty;
        while let Ty::Arr(a) = scalar {
            scalar = &a.elem;
        }
        // shortcut: every std_ulogic based net is resolved, also an unresolved std_ulogic one;
        // carry the subtype's resolution when multiple-driver errors on std_ulogic are wanted.
        let net = self
            .k
            .add_net(ty.size() as usize, self.cls(scalar) == Cls::Logic);
        // Of a record, the std_ulogic elements are: byte by byte.
        if let Ty::Rec(_) = scalar {
            let mut logic = vec![false; ty.size() as usize];
            self.logic_bytes(ty, 0, &mut logic);
            if logic.contains(&true) {
                self.k.nets[net as usize].logic = logic;
            }
        }
        let n = &self.k.nets[net as usize];
        // SAFETY: `cur` was just allocated with this length.
        ty.default_init(unsafe { std::slice::from_raw_parts_mut(n.cur, n.len) });
        self.probe(name, net, 0, ty)?;
        Ok(net)
    }

    /// Marks the bytes of a value of type `ty` at `off` that are std_ulogic elements.
    fn logic_bytes(&self, ty: &Ty, off: usize, out: &mut [bool]) {
        match ty {
            Ty::Arr(a) if a.len != UNCONSTRAINED && a.dynamic == 0 => {
                for i in 0..a.len as usize {
                    self.logic_bytes(&a.elem, off + i * a.elem.size() as usize, out);
                }
            }
            Ty::Rec(r) => {
                for (_, foff, fty) in &r.fields {
                    self.logic_bytes(fty, off + *foff as usize, out);
                }
            }
            _ if self.cls(ty) == Cls::Logic => out[off] = true,
            _ => {}
        }
    }

    /// Names a signal, or part of one, for the waveform file. Records and
    /// small arrays are split into their elements.
    fn probe(&mut self, name: String, net: u32, off: u32, ty: &Ty) -> R<()> {
        let mut leaves = vec![];
        self.leaves(name.clone(), off, ty, &mut leaves)?;
        for (name, off, len, kind, left, down, signed) in leaves {
            self.k.add_probe(rt::Probe {
                signed,
                name,
                net,
                off: off as usize,
                len,
                kind,
                left,
                down,
            });
        }
        // An array too large to split: a memory, read by element.
        if let Ty::Arr(a) = ty
            && a.elem.composite()
            && a.len > 64
            // shortcut: memories of records or of arrays of arrays are not listed; split
            // their elements when a design has one to look at.
            && matches!(self.cls(&a.elem), Cls::LVec | Cls::Uns | Cls::Sgn)
        {
            self.k.arrays.push(rt::Array {
                name,
                net,
                off: off as usize,
                elem: a.elem.size() as usize,
                count: a.len as usize,
                left: a.left,
                down: a.down,
                kind: Kind::Logic,
            });
        }
        Ok(())
    }

    /// The scalars and vectors a value is made of, for a probe or a variable each: name,
    /// byte offset, length, kind, left bound and direction. Records and small arrays are
    /// split into their elements.
    #[allow(clippy::type_complexity)]
    /// A vector of fixed_pkg's `sfixed`, which the window shows as a signed number.
    fn is_sfixed(&self, ty: &Ty) -> bool {
        let base = ty.arr().and_then(|a| self.an.decl(a.base));
        base.is_some_and(|d| d.name.eq_ignore_ascii_case("unresolved_sfixed"))
    }

    fn leaves(
        &mut self,
        name: String,
        off: u32,
        ty: &Ty,
        out: &mut Vec<(String, u32, usize, Kind, i64, bool, bool)>,
    ) -> R<()> {
        let kind = match (self.cls(ty), ty) {
            (Cls::Logic | Cls::LVec | Cls::Uns | Cls::Sgn, _) => Kind::Logic,
            (Cls::Int, _) => Kind::Int,
            (Cls::Real, _) => Kind::Real,
            (_, Ty::Enum(d, ..)) => Kind::Enum(self.enum_table(*d)?),
            // Another vector of std_ulogic (`sfixed`, `ufixed`): one row, not its bits.
            (_, Ty::Arr(a)) if self.cls(&a.elem) == Cls::Logic => Kind::Logic,
            (_, Ty::Rec(r)) => {
                for (field, foff, fty) in &r.fields {
                    self.leaves(format!("{name}.{field}"), off + foff, fty, out)?;
                }
                return Ok(());
            }
            // shortcut: a bit_vector or a string is listed element by element, and not at
            // all past 64 elements; give them a probe of their own kind when that is missed.
            (_, Ty::Arr(a)) if a.len <= 64 => {
                for i in 0..a.len {
                    let index = if a.down {
                        a.left - i as i64
                    } else {
                        a.left + i as i64
                    };
                    let at = off + i * a.elem.size();
                    self.leaves(format!("{name}({index})"), at, &a.elem, out)?;
                }
                return Ok(());
            }
            _ => return Ok(()),
        };
        out.push((
            name,
            off,
            ty.size() as usize,
            kind,
            ty.arr().map_or(0, |a| a.left),
            ty.arr().is_none_or(|a| a.down),
            matches!(self.cls(ty), Cls::Sgn | Cls::BSgn) || self.is_sfixed(ty),
        ));
        Ok(())
    }

    /// The entity, architecture, ... node of a design unit.
    /// The generic package that declares `d`, in its declaration or in its body.
    fn generic_of(&self, d: DeclId) -> Option<UnitId> {
        if self.generic_pkgs.is_empty() {
            return None;
        }
        let u = self.an.units().get(d.unit as usize)?;
        self.generic_pkgs.get(&(u.file, u.index)).copied()
    }

    fn global(&self, d: DeclId) -> Option<&Obj> {
        let inst = self
            .generic_of(d)
            .and_then(|g| self.cur_inst.get(&g).copied());
        self.globals.get(&(inst, d))
    }

    fn set_global(&mut self, d: DeclId, obj: Obj) {
        let inst = self
            .generic_of(d)
            .and_then(|g| self.cur_inst.get(&g).copied());
        self.globals.insert((inst, d), obj);
    }

    fn unit_node(&self, unit: UnitId) -> R<SyntaxNode> {
        let info = &self.an.units()[unit as usize];
        let mut units = self.roots[info.file as usize]
            .children()
            .filter(|c| c.kind() == K::DESIGN_UNIT);
        let du = units
            .nth(info.index)
            .ok_or("internal: design unit not found")?;
        du.children()
            .find(|c| c.kind() != K::CONTEXT_CLAUSE)
            .ok_or_else(|| "internal: empty design unit".into())
    }

    /// The library of the unit being compiled.
    fn library(&self) -> Option<&str> {
        let here = self.an.units().iter().find(|u| u.file == self.file);
        here.map(|u| u.library.as_str())
    }

    /// The unit of this kind and name: the one of `library` when several libraries have
    /// one, then the one of `work`.
    fn unit_in(&self, kind: DeclKind, name: &str, library: Option<&str>) -> Option<UnitId> {
        let units = self.an.units().iter().enumerate();
        let all: Vec<_> = units
            .filter(|(_, u)| u.kind == kind && u.name == name)
            .collect();
        let of = |l: &str| all.iter().rfind(|(_, u)| u.library.eq_ignore_ascii_case(l));
        (library.and_then(of).or(of("work")).or(all.first())).map(|(i, _)| *i as UnitId)
    }

    fn find_entity(&self, name: &str) -> Option<UnitId> {
        self.unit_in(DeclKind::Entity, name, self.library())
    }

    /// A configuration unit: its entity, the architecture it names and its block
    /// configuration.
    fn configuration(&self, name: &str) -> R<Binding> {
        self.configuration_in(name, self.library())
    }

    fn configuration_in(&self, name: &str, library: Option<&str>) -> R<Binding> {
        let unit = self.unit_in(DeclKind::Configuration, name, library);
        let unit = unit.ok_or_else(|| format!("no configuration `{name}`"))?;
        let info = &self.an.units()[unit as usize];
        let node = self.unit_node(unit)?;
        let key = |n: Option<SyntaxNode>| {
            n.as_ref()
                .and_then(last_ident)
                .map(|t| identifier_key(t.text()).to_string())
        };
        let entity = key(child(&node, K::NAME).or(child(&node, K::SELECTED_NAME)))
            .ok_or("internal: configuration without an entity")?;
        let ent = self
            .unit_in(DeclKind::Entity, &entity, Some(&info.library))
            .ok_or_else(|| format!("no entity `{entity}` for the configuration `{name}`"))?;
        let block = child(&node, K::BLOCK_CONFIGURATION);
        Ok(Binding {
            ent,
            arch: key(block.as_ref().and_then(|b| b.children().next())),
            config: block.map(|b| (info.file, b)),
            maps: None,
        })
    }

    /// The named architecture, or the last one analyzed.
    fn find_arch(&self, ent: UnitId, name: Option<&str>) -> R<UnitId> {
        let e = &self.an.units()[ent as usize];
        let mut archs = self.an.units().iter().enumerate().filter(|(_, u)| {
            u.kind == DeclKind::Architecture
                && u.primary.as_deref() == Some(e.name.as_str())
                && u.library == e.library
                && name.is_none_or(|n| n == u.name)
        });
        archs
            .next_back()
            .map(|(i, _)| i as UnitId)
            .ok_or_else(|| format!("no architecture found for entity `{}`", e.name))
    }
}

/// Builds one function: a process (`proc` is its id) or, with `NONE`, one
/// without parameters. It is kept only if `body` says so.
fn function<T>(
    cx: &mut Cx,
    proc: u32,
    body: impl FnOnce(&mut Fx) -> R<(T, bool)>,
) -> R<(T, Option<FuncId>)> {
    function_at(cx, proc, None, &mut HashMap::new(), body)
}

/// As [`function`], for a function declared before (it may call itself) which goes on with
/// the drivers of the process that calls it.
fn function_at<T>(
    cx: &mut Cx,
    proc: u32,
    declared: Option<FuncId>,
    drv: &mut HashMap<u32, u32>,
    body: impl FnOnce(&mut Fx) -> R<(T, bool)>,
) -> R<(T, Option<FuncId>)> {
    let unsized_before = UNSIZED.load(std::sync::atomic::Ordering::Relaxed);
    let mut ctx = cx.module.make_context();
    let mut fbc = FunctionBuilderContext::new();
    ctx.func.signature.call_conv = cx.call_conv;
    if proc != NONE {
        ctx.func.signature.params.push(AbiParam::new(I64));
    }
    ctx.func.signature.returns.push(AbiParam::new(I64));
    let mut b = FunctionBuilder::new(&mut ctx.func, &mut fbc);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    let mut fx = Fx {
        cx,
        b,
        proc,
        reads: vec![],
        drv: std::mem::take(drv),
        resumes: vec![],
        loops: vec![],
        loc: 0,
        frames: vec![],
        chain_id: None,
        text_call: None,
        passed: None,
        index_call: None,
        heap: false,
        temps: false,
        dead: false,
        apart: declared.is_some(),
    };
    let done = body(&mut fx);
    *drv = std::mem::take(&mut fx.drv);
    // What a caller that tries another way after an error did not ask for is forgotten.
    if UNSIZED.swap(unsized_before, std::sync::atomic::Ordering::Relaxed) != unsized_before {
        let at = fx
            .cx
            .k
            .locs
            .get(fx.loc as usize)
            .cloned()
            .unwrap_or_default();
        return Err(done.err().unwrap_or(format!(
            "{at}: a size that is only known when the simulation runs is not supported here yet"
        )));
    }
    let (out, keep) = done?;
    fx.b.seal_all_blocks();
    fx.b.finalize();
    if !keep {
        return Ok((out, None));
    }
    let id = match declared {
        Some(id) => id,
        None => cx
            .module
            .declare_anonymous_function(&ctx.func.signature)
            .map_err(|e| e.to_string())?,
    };
    if declared.is_some() {
        // A subprogram compiled apart may call one that is still being compiled: they
        // are given to the module together (see `Cx::settle`).
        cx.deferred.push((cx.scratches, id, ctx));
        return Ok((out, Some(id)));
    }
    if cx.queue {
        cx.queued.push((id, ctx));
        return Ok((out, Some(id)));
    }
    let path = cx.path.clone();
    cx.module
        .define_function(id, &mut ctx)
        .map_err(|e| format!("internal: code generation failed in {path}: {e:?}"))?;
    Ok((out, Some(id)))
}

/// Compiles a process, or an instance's initialization (`NONE`), to run during the simulation.
fn compile(cx: &mut Cx, proc: u32, body: impl FnOnce(&mut Fx) -> R<()>) -> R<()> {
    // The kernel notes which process each driver belongs to.
    let outer = std::mem::replace(&mut cx.k.compiling, Some(proc).filter(|p| *p != NONE));
    let queue = std::mem::replace(&mut cx.queue, true);
    let made = function(cx, proc, |fx| body(fx).map(|()| ((), true)));
    cx.queue = queue;
    cx.k.compiling = outer;
    let (_, id) = made?;
    cx.funcs.extend(id.map(|id| (id, proc)));
    Ok(())
}

/// Evaluates at elaboration: compiles `body` apart and, if it says that
/// its code must run (its result is not known otherwise), runs it now.
fn scratch<T>(cx: &mut Cx, body: impl FnOnce(&mut Fx) -> R<(T, bool)>) -> R<T> {
    cx.scratches = cx.scratches.wrapping_add(1);
    // A scratch function runs at once: it is never queued.
    let queue = std::mem::replace(&mut cx.queue, false);
    let done = function(cx, NONE, |fx| {
        let result = body(fx)?;
        let zero = fx.b.ins().iconst(I64, 0);
        fx.b.ins().return_(&[zero]);
        Ok(result)
    });
    cx.scratches = cx.scratches.wrapping_sub(1);
    cx.queue = queue;
    let (out, id) = done?;
    if let Some(id) = id {
        cx.module
            .finalize_definitions()
            .map_err(|e| e.to_string())?;
        let f = cx.module.get_finalized_function(id);
        rt::attach(&mut cx.k);
        // SAFETY: `f` is a finalized function of this signature.
        unsafe { std::mem::transmute::<*const u8, extern "C" fn() -> i64>(f)() };
    }
    Ok(out)
}

/// Compiles a process. `body` receives the block the process loops back
/// to, compiles what runs once, calls [`Fx::begin`], then compiles the loop.
fn process(cx: &mut Cx, label: &str, body: impl FnOnce(&mut Fx, Block) -> R<()>) -> R<()> {
    let pid = cx.k.add_proc(format!("{}/{label}", cx.path));
    compile(cx, pid, |fx| {
        let entry = fx.b.current_block().unwrap();
        let state = fx.b.block_params(entry)[0];
        let (dispatch, init, start) = (
            fx.b.create_block(),
            fx.b.create_block(),
            fx.b.create_block(),
        );
        fx.b.ins().jump(dispatch, &[]);
        fx.b.switch_to_block(init);
        body(fx, start)?;
        fx.b.ins().jump(start, &[]);
        // The state is 0 at first, then the number of the wait to resume after.
        // shortcut: a chain of compares; use a jump table when processes with many waits show up in profiles.
        fx.b.switch_to_block(dispatch);
        for (i, resume) in fx.resumes.clone().into_iter().enumerate() {
            let hit = fx.b.ins().icmp_imm(IntCC::Equal, state, i as i64 + 1);
            let next = fx.b.create_block();
            fx.b.ins().brif(hit, resume, &[], next, &[]);
            fx.b.switch_to_block(next);
        }
        fx.b.ins().jump(init, &[]);
        Ok(())
    })
}

/// What a configuration binds a component instance to.
struct Binding {
    ent: UnitId,
    arch: Option<String>,
    /// The block configuration for the instances inside.
    config: Option<(FileId, SyntaxNode)>,
    /// The binding indication, when it has a generic map or a port map of its own.
    maps: Option<(FileId, SyntaxNode)>,
}

/// Elaborates one instance of an entity: its ports and generics, its
/// declarations, then its statements.
fn instance(
    cx: &mut Cx,
    ent: UnitId,
    arch: UnitId,
    path: String,
    mut generics: HashMap<String, Obj>,
    mut ports: HashMap<String, Obj>,
    // The ports that an instantiation in Verilog connects: net, offset and bytes of each wire.
    mut wires: HashMap<String, (u32, u32, u32)>,
) -> R<()> {
    let units = cx.an.units();
    let design = format!(
        "{}({})",
        units[ent as usize].name, units[arch as usize].name
    );
    cx.insts.insert(path.clone(), design.to_lowercase());
    let config = cx.next_config.take();
    let saved = (
        cx.scope.clone(),
        cx.file,
        std::mem::replace(&mut cx.path, path),
        std::mem::replace(&mut cx.config, config),
    );
    // The processes of this instance, and the ports that are sources of their actuals.
    let (procs, sources) = (cx.k.procs.len() as u32, cx.k.port_inits.len());
    let result = compile(cx, NONE, |fx| {
        fx.cx.file = fx.cx.an.units()[ent as usize].file;
        let entity = fx.cx.unit_node(ent)?;
        // Its own generics and ports: not the parameters of a subprogram it declares.
        for decl in (entity.children())
            .filter(|c| matches!(c.kind(), K::GENERIC_CLAUSE | K::PORT_CLAUSE))
            .flat_map(|c| c.descendants())
            .filter(|d| d.kind() == K::INTERFACE_OBJECT_DECL)
        {
            let is_port = decl.ancestors().any(|a| a.kind() == K::PORT_CLAUSE);
            let ind = child(&decl, K::SUBTYPE_INDICATION)
                .ok_or("internal: interface without a subtype")?;
            let ty = fx.subtype(&ind)?;
            let default = after(&decl, K::COLON_EQ);
            for id in child(&decl, K::IDENT_LIST).iter().flat_map(idents) {
                let key = identifier_key(id.text());
                let d = fx.decl_at(&id)?;
                if let Some((net, off, bytes)) = wires.remove(&key).filter(|_| is_port) {
                    // A wire of Verilog is the port: it takes the range `bytes - 1 downto 0`
                    // when the port has none.
                    let ty = match ty.arr() {
                        Some(a) if a.len == UNCONSTRAINED => Ty::Arr(Rc::new(Arr {
                            base: a.base,
                            elem: a.elem.clone(),
                            left: bytes as i64 - 1,
                            down: true,
                            len: bytes / a.elem.size().max(1),
                            dynamic: 0,
                        })),
                        _ => ty.clone(),
                    };
                    let logic =
                        matches!(fx.cx.cls(&ty), Cls::Logic | Cls::LVec | Cls::Uns | Cls::Sgn);
                    if !logic || ty.size() != bytes {
                        let (path, bits) = (&fx.cx.path, ty.size());
                        return fx.err(&decl, &format!("the port `{key}` in {path} is connected to {bytes} bits of Verilog: it must be std_logic based and of that size (it has {bits})"));
                    }
                    fx.cx
                        .probe(format!("{}/{key}", fx.cx.path), net, off, &ty)?;
                    fx.cx.define(d, Obj::Sig { net, off, ty }, false);
                    continue;
                }
                let obj = match if is_port {
                    ports.remove(&key)
                } else {
                    generics.remove(&key)
                } {
                    Some(actual) => fx.bind(&decl, &key, &ty, actual, is_port)?,
                    None if is_port => {
                        if !ty.constrained() {
                            return fx.err(
                                &decl,
                                &format!("unconnected port `{key}` needs a constrained type"),
                            );
                        }
                        let net = fx.cx.new_net(format!("{}/{key}", fx.cx.path), &ty)?;
                        if let Some(init) = &default {
                            fx.init_net(net, &ty, init)?;
                        }
                        Obj::Sig {
                            net,
                            off: 0,
                            ty: ty.clone(),
                        }
                    }
                    // `-gW=8` reaches every generic of that name that no generic map sets, as
                    // in ModelSim; `-g/top/u1/W=8` only that one.
                    None => match (fx.cx.given_for(&key), &default) {
                        (Some(text), _) => {
                            let value = fx
                                .given(&ty, &text)
                                .map_err(|e| format!("generic {key}={text}: {e}"))?;
                            fx.bind(&decl, &key, &ty, value, false)?
                        }
                        (None, Some(init)) => fx.constant(Some(&ty), init)?,
                        (None, None) => {
                            return fx.err(&decl, &format!("generic `{key}` has no value"));
                        }
                    },
                };
                let source = [K::OUT_KW, K::INOUT_KW, K::BUFFER_KW]
                    .iter()
                    .any(|k| has(&decl, *k));
                if let (true, Obj::Sig { net, off, ty }) = (is_port && source, &obj)
                    && ty.constrained()
                    && !ty.dynamic()
                {
                    // What drives the port starts from its default value: see `PortInit`.
                    let mut bytes = vec![0; ty.size() as usize];
                    ty.default_init(&mut bytes);
                    match default.as_ref().map(|init| fx.constant(Some(ty), init)) {
                        Some(Ok(Obj::Const(k, _))) => {
                            let n = bytes.len().min(8);
                            bytes[..n].copy_from_slice(&k.to_le_bytes()[..n]);
                        }
                        // SAFETY: elaboration just computed the constant at `addr`, as
                        // long as its type says.
                        Some(Ok(Obj::Mem(addr, t))) if t.size() as usize == bytes.len() => unsafe {
                            let made = std::slice::from_raw_parts(addr as *const u8, bytes.len());
                            bytes.copy_from_slice(made);
                        },
                        // Without a default, or one that only the simulation computes:
                        // the one of the type.
                        _ => {}
                    }
                    fx.cx.k.port_inits.push(rt::PortInit {
                        net: *net,
                        off: *off as usize,
                        default: bytes,
                        procs: (procs, NONE),
                    });
                }
                fx.cx.define(d, obj, false);
            }
        }
        if let Some(name) = generics
            .keys()
            .chain(ports.keys())
            .chain(wires.keys())
            .next()
        {
            return Err(format!(
                "{}: entity has no generic or port `{name}`",
                fx.cx.path
            ));
        }
        // The declarations and statements of the entity are of this instance, as those of
        // the architecture.
        let ends = [K::GENERIC_CLAUSE, K::PORT_CLAUSE, K::LABEL];
        let mut statements = false;
        for el in entity.children_with_tokens() {
            match el.as_node() {
                None => statements |= el.kind() == K::BEGIN_KW,
                Some(c) if ends.contains(&c.kind()) => {}
                Some(c) if statements => fx.concurrent(c)?,
                Some(c) => fx.decl(c)?,
            }
        }
        fx.cx.file = fx.cx.an.units()[arch as usize].file;
        let body = fx.cx.unit_node(arch)?;
        fx.region(&body)?;
        let zero = fx.b.ins().iconst(I64, 0);
        fx.b.ins().return_(&[zero]);
        Ok(())
    });
    (cx.scope, cx.file, cx.path, cx.config) = saved;
    let end = cx.k.procs.len() as u32;
    for port in cx.k.port_inits[sources..]
        .iter_mut()
        .filter(|p| p.procs.1 == NONE)
    {
        port.procs.1 = end;
    }
    result
}

impl Cx<'_> {
    /// The value that `-g` gives to the generic `key` of the instance being elaborated.
    fn given_for(&mut self, key: &str) -> Option<String> {
        let path = self.path.clone();
        self.given_at(&path, key)
    }

    /// The same for the instance at `path`.
    fn given_at(&mut self, path: &str, key: &str) -> Option<String> {
        let full = format!("{path}/{key}");
        let name = [full.as_str(), key]
            .into_iter()
            .find(|k| self.given.contains_key(*k))?;
        self.given_used.insert(name.to_string());
        self.given.get(name).cloned()
    }
}

impl<'a> Fx<'_, 'a, '_> {
    // Locations and names.

    fn loc_text(&self, n: &SyntaxNode) -> String {
        let file = &self.cx.an.files()[self.cx.file as usize];
        format!(
            "{}({})",
            file.path.display(),
            file.line_index.line(n.text_range().start()) + 1
        )
    }

    fn err<T>(&self, n: &SyntaxNode, msg: &str) -> R<T> {
        Err(format!("{}: {msg}", self.loc_text(n)))
    }

    fn unsupported<T>(&self, n: &SyntaxNode, what: &str) -> R<T> {
        self.err(n, &format!("{what} is not supported yet"))
    }

    fn set_loc(&mut self, n: &SyntaxNode) {
        self.cx.k.locs.push(self.loc_text(n));
        self.loc = self.cx.k.locs.len() as i64 - 1;
    }

    /// Before a statement of a process at `loc`: a breakpoint or `step` stops here. One
    /// load and one branch when none is set, which still cost 15% of the speed of NEORV32:
    /// only in a design that was loaded for debugging.
    /// Where this process counts the subprogram calls it is in, when compiled for debugging;
    /// 8 bytes further, the depth that `step -over` does not go below.
    fn depth(&mut self) -> Option<V> {
        if self.proc == NONE || !self.cx.k.debug {
            return None;
        }
        let k = &mut self.cx.k;
        let at = *self
            .cx
            .depths
            .entry(self.proc)
            .or_insert_with(|| k.alloc(16) as usize);
        Some(V::K(at as i64))
    }

    /// Into a subprogram (1) or out of it (-1).
    fn deeper(&mut self, by: i64) {
        let Some(at) = self.depth() else { return };
        let int = WORD;
        let depth = self.load_at(at, &int);
        let depth = self.ibin(Op::Add, depth, V::K(by));
        self.store(at, 0, &int, depth);
        if by < 0 {
            // Out of the subprogram where a `step -over` began: its caller is the limit now.
            let limit = self.ibin(Op::Add, at, V::K(8));
            let (old, depth) = (self.load_at(limit, &int), self.val(depth));
            let (old, new) = (self.val(old), depth);
            let least = self.b.ins().smin(old, new);
            self.store(limit, 0, &int, V::S(least));
        }
    }

    /// Lists a variable, a constant or a parameter of this process for `examine` and the
    /// window: what has memory of its own, a signal as it is now, and a constant.
    fn local(&mut self, scope: &str, name: String, obj: &Obj) -> R<()> {
        // The locals of a subprogram are only looked at where a run can stop inside it.
        if self.proc == NONE || !scope.is_empty() && !self.cx.k.debug {
            return Ok(());
        }
        let (addr, ty) = match obj {
            Obj::Mem(addr, ty) => (*addr, ty),
            Obj::Sig { net, off, ty } => {
                let cur = self.cx.k.nets[*net as usize].cur as usize;
                (cur + *off as usize, ty)
            }
            Obj::Const(k, ty) if !ty.composite() => {
                let at = self.cx.k.alloc(8);
                // SAFETY: `at` was just allocated with 8 bytes; a scalar is 1 or 8 of them.
                unsafe { *(at as *mut i64) = *k };
                (at as usize, ty)
            }
            _ => return Ok(()),
        };
        if ty.dynamic() || !ty.constrained() {
            return Ok(());
        }
        let mut leaves = vec![];
        self.cx.leaves(name, 0, ty, &mut leaves)?;
        for (name, off, len, kind, left, down, _) in leaves {
            self.cx.k.vars.push(rt::Var {
                proc: self.proc,
                scope: scope.to_string(),
                name,
                addr: addr + off as usize,
                len,
                kind,
                left,
                down,
            });
        }
        Ok(())
    }

    /// The subprograms being expanded here, as the kernel names them at a stop: 0 for none,
    /// and when the design is not compiled for debugging.
    fn chain(&mut self) -> i64 {
        if self.frames.is_empty() || !self.cx.k.debug {
            return 0;
        }
        // Each statement of a body asks: the answer holds until a call starts or ends.
        if let Some(id) = self.chain_id {
            return id;
        }
        let chain: Vec<(String, u32)> = (self.frames.iter().rev())
            .map(|f| (f.name.clone(), f.call))
            .collect();
        let chains = &mut self.cx.k.chains;
        if chains.is_empty() {
            chains.push(vec![]);
        }
        chains.push(chain);
        let id = chains.len() as i64 - 1;
        self.chain_id = Some(id);
        id
    }

    fn breakable(&mut self, loc: i64) {
        if self.proc == NONE || !self.cx.k.debug {
            return;
        }
        let armed = self.cx.k.armed() as i64;
        let armed = self.b.ins().iconst(I64, armed);
        let on = self.b.ins().uload8(I64, MemFlags::trusted(), armed, 0);
        let (stop, go) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(on, stop, &[], go, &[]);
        self.b.switch_to_block(stop);
        let depth = self.depth().unwrap_or(V::K(0));
        let chain = V::K(self.chain());
        self.call(
            rt::rt_break as *const () as usize,
            &[V::K(loc), depth, chain],
        );
        self.b.ins().jump(go, &[]);
        self.b.switch_to_block(go);
    }

    fn targets(&self, t: &SyntaxToken) -> Vec<DeclId> {
        let r = self
            .cx
            .ref_at
            .get(&(self.cx.file, t.text_range().start().into()));
        let found: Vec<DeclId> = r.map_or(vec![], |r| {
            (r.targets.iter())
                .filter_map(|t| match t {
                    Target::Decl(d) => Some(*d),
                    _ => None,
                })
                .collect()
        });
        if self.cx.generic_pkgs.is_empty() {
            return found;
        }
        // A generic of a package that is a subprogram is what the instance gives it.
        let given = |d: &DeclId| match self.generic_subprogram(*d) {
            Some(actual) if !actual.is_empty() => actual,
            _ => vec![*d],
        };
        found.iter().flat_map(given).collect()
    }

    /// The name of the function that `head` calls, as the built-in functions are known by
    /// theirs: a generic of a package that stands for one of them has its name.
    fn fn_name(&self, head: &SyntaxNode) -> String {
        let Some(t) = last_ident(head) else {
            return String::new();
        };
        let written = identifier_key(t.text());
        if self.cx.generic_pkgs.is_empty() {
            return written;
        }
        let std = (self.targets(&t).into_iter())
            .find(|d| self.cx.std_name(*d).is_some())
            .and_then(|d| self.cx.an.decl(d));
        std.map_or(written, |decl| identifier_key(&decl.name))
    }

    /// The association of the generic map of the instance `inst` for the generic `name`,
    /// when it has one by name.
    fn generic_actual(&self, inst: DeclId, name: &str) -> Option<(FileId, SyntaxNode)> {
        let idecl = self.cx.an.decl(inst)?;
        let node = (self.decl_node(idecl, &[K::PACKAGE_INSTANTIATION_DECL])).ok()?;
        let list = child(&child(&node, K::GENERIC_MAP_ASPECT)?, K::ASSOCIATION_LIST)?;
        // shortcut: a type or a subprogram given by position is not found; count the
        // generics of the package when a design does that.
        let formal = |el: &SyntaxNode| {
            let f = el.children().next().filter(|_| has(el, K::ARROW))?;
            Some(identifier_key(f.text().to_string().trim()))
        };
        let el = list
            .children()
            .find(|el| formal(el).as_deref() == Some(&*identifier_key(name)))?;
        Some((idecl.file, el.children().last()?))
    }

    /// The subprograms that the generic `d` of a package stands for, in the instance that
    /// is being compiled. None when `d` is no such generic.
    fn generic_subprogram(&self, d: DeclId) -> Option<Vec<DeclId>> {
        let decl = self.cx.an.decl(d)?;
        if decl.kind != DeclKind::GenericSubprogram {
            return None;
        }
        let g = self.cx.generic_of(d)?;
        let inst = *self.cx.cur_inst.get(&g)?;
        if let Some(known) = self.cx.inst_subs.borrow().get(&(inst, d)) {
            return Some(known.clone());
        }
        let at = |file: FileId, t: &SyntaxToken| -> Vec<DeclId> {
            let r = (self.cx.ref_at).get(&(file, t.text_range().start().into()));
            let found = r.iter().flat_map(|r| r.targets.iter());
            found
                .filter_map(|t| match t {
                    Target::Decl(d) => Some(*d),
                    _ => None,
                })
                .collect()
        };
        let found = match self.generic_actual(inst, &decl.name) {
            Some((file, actual)) => last_ident(&actual).map_or(vec![], |t| at(file, &t)),
            // `is <>`: the subprograms of that name.
            // shortcut: all of them in the design, not only those that the place of the
            // instance sees; the types of the arguments choose.
            None => {
                let same = |x: &(DeclId, &Decl)| {
                    matches!(x.1.kind, DeclKind::Function | DeclKind::Procedure)
                        && identifier_key(&x.1.name) == identifier_key(&decl.name)
                };
                self.cx.an.decls().filter(same).map(|x| x.0).collect()
            }
        };
        (self.cx.inst_subs.borrow_mut()).insert((inst, d), found.clone());
        Some(found)
    }

    /// The declaration a name refers to.
    fn target(&self, n: &SyntaxNode) -> Option<(DeclId, &'a Decl)> {
        let d = *self.targets(&last_ident(n)?).first()?;
        Some((d, self.cx.an.decl(d)?))
    }

    /// The declaration an identifier declares.
    fn decl_at(&self, t: &SyntaxToken) -> R<DeclId> {
        let d = self
            .cx
            .decl_at
            .get(&(self.cx.file, t.text_range().start().into()));
        d.copied()
            .ok_or_else(|| format!("internal: no declaration for `{}`", t.text()))
    }

    /// The syntax node of a declaration, of one of `kinds`.
    fn decl_node(&self, decl: &Decl, kinds: &[K]) -> R<SyntaxNode> {
        let el = self.cx.roots[decl.file as usize].covering_element(decl.full_range);
        let node = el
            .as_node()
            .cloned()
            .or_else(|| el.parent())
            .ok_or("internal: declaration without a node")?;
        let found = node.ancestors().find(|a| kinds.contains(&a.kind()));
        found.ok_or_else(|| {
            format!(
                "`{}` is declared in a way that is not supported yet",
                decl.name
            )
        })
    }

    /// Runs `f` with names resolved in another file.
    fn in_file<T>(&mut self, file: FileId, f: impl FnOnce(&mut Self) -> R<T>) -> R<T> {
        let saved = std::mem::replace(&mut self.cx.file, file);
        let result = f(self);
        self.cx.file = saved;
        result
    }

    // Emitting code.

    fn val(&mut self, v: V) -> Value {
        match v {
            V::K(k) => self.b.ins().iconst(I64, k),
            V::S(s) => s,
        }
    }

    /// Calls a kernel helper; every argument and the result are i64.
    fn call(&mut self, f: usize, args: &[V]) -> V {
        let vals: Vec<Value> = args.iter().map(|&a| self.val(a)).collect();
        let mut sig = Signature::new(self.cx.call_conv);
        sig.params = vec![AbiParam::new(I64); vals.len()];
        sig.returns.push(AbiParam::new(I64));
        let sig = self.b.import_signature(sig);
        let f = self.b.ins().iconst(I64, f as i64);
        let inst = self.b.ins().call_indirect(sig, f, &vals);
        V::S(self.b.inst_results(inst)[0])
    }

    /// Copies `size` bytes from `src` to `dst`, which may overlap. A short copy of a known
    /// size is inlined: every piece is loaded before any is stored.
    fn copy(&mut self, dst: V, src: V, size: V) {
        let n = match size {
            V::K(n) if (0..=64).contains(&n) => n,
            _ => {
                self.call(rt::rt_copy as *const () as usize, &[dst, src, size]);
                return;
            }
        };
        let (d, s) = (self.val(dst), self.val(src));
        let mut pieces = vec![];
        let mut at = 0;
        for (w, ty) in [(8, I64), (4, I32), (2, I16), (1, I8)] {
            while n - at >= w {
                pieces.push((
                    at as i32,
                    self.b.ins().load(ty, MemFlags::trusted(), s, at as i32),
                ));
                at += w;
            }
        }
        for (at, v) in pieces {
            self.b.ins().store(MemFlags::trusted(), v, d, at);
        }
    }

    fn ibin(&mut self, op: Op, a: V, b: V) -> V {
        if let (V::K(x), V::K(y)) = (a, b)
            && (y != 0 || !matches!(op, Op::Div | Op::Rem | Op::Mod))
        {
            return V::K(fold(op, x, y));
        }
        let (x, mut y) = (self.val(a), self.val(b));
        let cc = match op {
            Op::Eq => IntCC::Equal,
            Op::Ne => IntCC::NotEqual,
            Op::Lt => IntCC::SignedLessThan,
            Op::Le => IntCC::SignedLessThanOrEqual,
            Op::Gt => IntCC::SignedGreaterThan,
            Op::Ge => IntCC::SignedGreaterThanOrEqual,
            _ => {
                if matches!(op, Op::Div | Op::Rem | Op::Mod) {
                    let checked = self.call(
                        rt::rt_nonzero as *const () as usize,
                        &[V::S(y), V::K(self.loc)],
                    );
                    y = self.val(checked);
                }
                let i = self.b.ins();
                return V::S(match op {
                    Op::Add => i.iadd(x, y),
                    Op::Sub => i.isub(x, y),
                    Op::Mul => i.imul(x, y),
                    Op::Div => i.sdiv(x, y),
                    Op::Rem => i.srem(x, y),
                    Op::And => i.band(x, y),
                    Op::Or => i.bor(x, y),
                    Op::Xor => i.bxor(x, y),
                    _ => {
                        // VHDL `mod` takes the sign of the divisor.
                        let r = i.srem(x, y);
                        let s = self.b.ins().iadd(r, y);
                        self.b.ins().srem(s, y)
                    }
                });
            }
        };
        let c = self.b.ins().icmp(cc, x, y);
        V::S(self.b.ins().uextend(I64, c))
    }

    /// An operation on real numbers, done now when the operands are known.
    // shortcut: a call for each operation; emit floating point instructions when a
    // design that computes with reals shows up in profiles.
    fn real(&mut self, op: i64, a: V, b: V) -> V {
        match (a, b) {
            (V::K(x), V::K(y)) => V::K(rt::rt_real(op, x, y)),
            _ => self.call(rt::rt_real as *const () as usize, &[V::K(op), a, b]),
        }
    }

    fn temp(&mut self, bytes: u32) -> V {
        let slot = self.b.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            bytes.max(1),
            3,
        ));
        V::S(self.b.ins().stack_addr(I64, slot, 0))
    }

    /// Memory for a value whose size the code computes, until the statement ends.
    fn temp_v(&mut self, bytes: V) -> V {
        match bytes {
            V::K(k) => self.temp(k as u32),
            _ => {
                self.temps = true;
                self.call(rt::rt_tmp as *const () as usize, &[bytes])
            }
        }
    }

    /// The left bound, the right bound and the length of an array.
    fn bounds(&mut self, a: &Arr) -> (V, V, V) {
        if a.dynamic == 0 {
            return (V::K(a.left), V::K(a.right()), V::K(a.len as i64));
        }
        let int = WORD;
        let left = self.load_at(V::K(a.dynamic as i64), &int);
        let len = self.load_at(V::K(a.dynamic as i64 + 8), &int);
        let span = self.ibin(Op::Sub, len, V::K(1));
        let right = self.ibin(if a.down { Op::Sub } else { Op::Add }, left, span);
        (left, right, len)
    }

    /// The size of a value in bytes.
    fn size_v(&mut self, ty: &Ty) -> V {
        match ty {
            // Elements may be of a size that the code computes too.
            Ty::Arr(a) if a.dynamic != 0 || a.elem.dynamic() => {
                let (_, _, len) = self.bounds(a);
                let each = self.size_v(&a.elem);
                self.ibin(Op::Mul, len, each)
            }
            _ => V::K(ty.size() as i64),
        }
    }

    /// The type of `like` with these bounds: computed by the code unless both are known.
    fn sized(&mut self, like: &Arr, left: V, down: bool, len: V) -> Ty {
        if let (V::K(left), V::K(len)) = (left, len) {
            return like.with(left, down, len.max(0) as u32);
        }
        let slot = self.cx.k.alloc(16) as usize;
        self.store(V::K(slot as i64), 0, &WORD, left);
        self.store(V::K(slot as i64), 8, &WORD, len);
        Ty::Arr(Rc::new(Arr {
            base: like.base,
            elem: like.elem.clone(),
            left: 0,
            down,
            len: 0,
            dynamic: slot,
        }))
    }

    /// Two arrays must have the same length: checked now, or by the code.
    /// The scalar elements of a signal of subtype `ind` (type `ty`, at byte `off`) that a
    /// resolution function of the design resolves: offset, size and function.
    /// shortcut: signals declared in the design only, and a function for a scalar; add
    /// ports left open and functions that resolve a whole array when a design has them.
    fn resolutions(
        &mut self,
        ind: &SyntaxNode,
        ty: &Ty,
        off: u32,
        out: &mut Vec<(u32, u32, DeclId)>,
    ) -> R<()> {
        if let Some(res) = child(ind, K::RESOLUTION_INDICATION) {
            let name = (res.descendants_with_tokens())
                .filter_map(|e| e.into_token())
                .find(|t| matches!(t.kind(), K::IDENT | K::EXT_IDENT));
            let ids = name.map(|t| self.targets(&t)).unwrap_or_default();
            let (elem, count) = match ty {
                Ty::Arr(a) if a.len != UNCONSTRAINED && a.dynamic == 0 => (&a.elem, a.len),
                _ => (ty, 1),
            };
            // `resolved` of std_logic_1164 is the kernel's own. Of overloads
            // (`resolved_max` of OSVVM), the one that returns the element's type.
            let own: Vec<DeclId> = (ids.into_iter())
                .filter(|d| self.cx.std_name(*d).is_none())
                .collect();
            let first = own.first().copied();
            let returns = |fx: &mut Self, d: &DeclId, ty: &Ty| {
                let ret = (fx.body_of(*d).ok()).and_then(|(file, b)| fx.returned(ind, file, &b));
                ret.is_some_and(|r| fx.compatible(ty, &r))
            };
            // A function that makes one value of the whole type: a record, or an array
            // resolved as one value.
            if ty.composite()
                && ty.constrained()
                && !ty.dynamic()
                && let Some(f) = own.iter().find(|d| returns(self, d, ty))
            {
                out.push((off, ty.size(), *f));
                return Ok(());
            }
            let fitting = own.into_iter().find(|d| returns(self, d, elem));
            let Some(f) = fitting.or(first) else {
                return Ok(());
            };
            if elem.composite() {
                return self.unsupported(
                    ind,
                    "a resolution function for the composite elements of an array",
                );
            }
            out.extend((0..count).map(|i| (off + i * elem.size(), elem.size(), f)));
            return Ok(());
        }
        let mark = ind.children().find(|c| c.kind() != K::RANGE_CONSTRAINT);
        let mut mark = mark.ok_or("internal: missing type mark")?;
        while mark.kind() == K::CALL_EXPR {
            mark = mark.children().next().unwrap_or(mark.clone());
        }
        let Some((_, decl)) = self.target(&mark) else {
            return Ok(());
        };
        if !matches!(decl.kind, DeclKind::Type | DeclKind::Subtype) {
            return Ok(());
        }
        let node = self.decl_node(decl, &[K::SUBTYPE_DECL, K::TYPE_DECL])?;
        self.in_file(decl.file, |fx| {
            if let Some(inner) = child(&node, K::SUBTYPE_INDICATION) {
                return fx.resolutions(&inner, ty, off, out);
            }
            let def = node.children().find(|c| c.kind() != K::LABEL);
            match (def, ty) {
                (Some(def), Ty::Arr(a)) if def.kind() == K::ARRAY_TYPE_DEF => {
                    let elem = (def.children())
                        .filter(|c| c.kind() == K::SUBTYPE_INDICATION)
                        .last()
                        .ok_or("internal: array without element type")?;
                    if a.len == UNCONSTRAINED || a.dynamic != 0 {
                        return Ok(());
                    }
                    let mut one = vec![];
                    fx.resolutions(&elem, &a.elem, 0, &mut one)?;
                    for i in 0..a.len * !one.is_empty() as u32 {
                        let at = off + i * a.elem.size();
                        out.extend(one.iter().map(|(o, size, f)| (at + o, *size, *f)));
                    }
                }
                (Some(def), Ty::Rec(r)) if def.kind() == K::RECORD_TYPE_DEF => {
                    for el in def.children().filter(|c| c.kind() == K::ELEMENT_DECL) {
                        let Some(ind) = child(&el, K::SUBTYPE_INDICATION) else {
                            continue;
                        };
                        for id in child(&el, K::IDENT_LIST).iter().flat_map(idents) {
                            let key = identifier_key(id.text());
                            if let Some(f) = r.fields.iter().find(|f| f.0 == *key) {
                                fx.resolutions(&ind, &f.2, off + f.1, out)?;
                            }
                        }
                    }
                }
                _ => {}
            }
            Ok(())
        })
    }

    /// The resolution function `f` compiled for the kernel to call: it reads the number
    /// of drivers and the address of their values at the memory returned with it, and
    /// writes the resolved value after them.
    fn resolver(&mut self, n: &SyntaxNode, f: DeclId) -> R<(FuncId, usize)> {
        if let Some(made) = self.cx.resolver_fns.get(&f) {
            return Ok(*made);
        }
        // The count, the address of the values, then room for the result.
        let mut buf = 0;
        let (_, id) = function(self.cx, NONE, |fx| {
            // `n` stands for the one actual: the drivers' values, passed below.
            let Some(c) = fx.overload(n, &[f], std::slice::from_ref(n))? else {
                return fx.err(n, "a resolution function takes one parameter");
            };
            let Some(Ty::Arr(a)) = c.4.first().cloned() else {
                return fx.err(n, "a resolution function takes an array of values");
            };
            if !a.elem.constrained() || a.elem.dynamic() {
                return fx.unsupported(n, "a resolution function for values of this type");
            }
            buf = fx.cx.k.alloc(16 + a.elem.size().max(8) as usize) as usize;
            let count = fx.load_at(V::K(buf as i64), &WORD);
            let values = fx.load_at(V::K(buf as i64 + 8), &WORD);
            // From the left bound of the index subtype, as for any open array.
            let ty = fx.sized(&a, V::K(a.left), false, count);
            fx.passed = Some(Obj::At(values, ty));
            let Some((ty, v)) = fx.expand(n, c)? else {
                return fx.err(n, "a resolution function returns a value");
            };
            fx.store(V::K(buf as i64 + 16), 0, &ty, v);
            let zero = fx.b.ins().iconst(I64, 0);
            fx.b.ins().return_(&[zero]);
            Ok(((), true))
        })?;
        let made = (id.ok_or("internal: no resolution function")?, buf);
        self.cx.resolver_fns.insert(f, made);
        Ok(made)
    }

    /// `(a, b) := v`: the variables of the aggregate take the value's elements in order,
    /// a vector taking as many elements as it has.
    /// With `signal` (delay and flags of `assign`), the targets are signals.
    /// A record's elements may be named: `(b => x, a => y) := rec`.
    /// shortcut: targets of a known size, and no choices for an array; add them when
    /// a design needs them.
    fn spread(
        &mut self,
        n: &SyntaxNode,
        target: &SyntaxNode,
        value: &SyntaxNode,
        signal: Option<(V, i64)>,
    ) -> R<()> {
        let (mut places, mut names) = (vec![], vec![]);
        for assoc in (target.children()).filter(|c| c.kind() == K::ELEMENT_ASSOCIATION) {
            let choices = child(&assoc, K::CHOICES);
            names.push(choices.map(|c| identifier_key(c.text().to_string().trim()).to_string()));
            let Some(el) = assoc.children().last() else {
                return self.err(n, "incomplete aggregate");
            };
            let p = self.place(&el)?;
            if p.sig.is_some() != signal.is_some() || p.konst.is_some() {
                let what = if signal.is_some() {
                    "signal"
                } else {
                    "variable"
                };
                return self.err(n, &format!("`{}` is not a {what}", el.text()));
            }
            if p.ty.dynamic() || !p.ty.constrained() {
                return self.unsupported(n, "an aggregate target of a size the code computes");
            }
            places.push(p);
        }
        if places.iter().all(|p| p.ty == places[0].ty) && value.kind() == K::CALL_EXPR {
            self.cx.wanted_elem = places.first().map(|p| p.ty.clone());
        }
        let done = self.expr(value, None);
        self.cx.wanted_elem = None;
        let (ty, v) = done?;
        // The value first: it may be made of the targets (`(a, b) := (b, a)`).
        let size = self.size_v(&ty);
        let copy = self.temp_v(size);
        self.store(copy, 0, &ty, v);
        let total: u32 = places.iter().map(|p| p.ty.size()).sum();
        if names.iter().any(|name| name.is_some()) {
            // Each target at the place of its element in the record.
            let rec = if let Ty::Rec(r) = &ty { Some(r) } else { None };
            let order = rec.and_then(|r| {
                let at = |(i, name): (usize, &Option<String>)| match name {
                    None => Some(i),
                    Some(k) => r.fields.iter().position(|f| f.0 == *k),
                };
                names.iter().enumerate().map(at).collect::<Option<Vec<_>>>()
            });
            let Some(order) = order else {
                return self.unsupported(n, "an aggregate target with these choices");
            };
            let mut sorted: Vec<_> = order.into_iter().zip(places).collect();
            sorted.sort_by_key(|(i, _)| *i);
            places = sorted.into_iter().map(|(_, p)| p).collect();
        }
        match &ty {
            Ty::Arr(a) => {
                let whole = a.with(0, false, total / a.elem.size().max(1));
                self.same_size(n, &ty, &whole)?;
            }
            Ty::Rec(r) if r.fields.len() == places.len() => {}
            _ => return self.err(n, "value of the wrong type for this aggregate"),
        }
        let mut off = 0;
        for p in places {
            let at = self.ibin(Op::Add, copy, V::K(off));
            let v = if p.ty.composite() {
                at
            } else {
                self.load_at(at, &p.ty)
            };
            match signal {
                Some((delay, flags)) => self.assign(n, &p, (p.ty.clone(), v), delay, flags)?,
                None => self.store(p.addr, 0, &p.ty, v),
            }
            off += p.ty.size() as i64;
        }
        Ok(())
    }

    fn same_size(&mut self, n: &SyntaxNode, a: &Ty, b: &Ty) -> R<()> {
        let dynamic = |t: &Ty| t.arr().is_some_and(|a| a.dynamic != 0);
        if !dynamic(a) && !dynamic(b) {
            return match a.size() == b.size() {
                true => Ok(()),
                false => self.err(n, "value of the wrong length"),
            };
        }
        let (a, b) = (self.size_v(a), self.size_v(b));
        self.call(
            rt::rt_same_size as *const () as usize,
            &[a, b, V::K(self.loc)],
        );
        Ok(())
    }

    fn load_at(&mut self, addr: V, ty: &Ty) -> V {
        let a = self.val(addr);
        V::S(match ty {
            Ty::Enum(..) => self.b.ins().uload8(I64, MemFlags::trusted(), a, 0),
            _ => self.b.ins().load(I64, MemFlags::trusted(), a, 0),
        })
    }

    /// Stores a value of type `ty` at `addr + off`.
    fn store(&mut self, addr: V, off: i64, ty: &Ty, v: V) {
        let addr = self.ibin(Op::Add, addr, V::K(off));
        if ty.composite() {
            let size = self.size_v(ty);
            self.copy(addr, v, size);
            return;
        }
        let (a, v) = (self.val(addr), self.val(v));
        match ty {
            Ty::Enum(..) => self.b.ins().istore8(MemFlags::trusted(), v, a, 0),
            _ => self.b.ins().store(MemFlags::trusted(), v, a, 0),
        };
    }

    /// The address of a value: an array is one already, a scalar is spilled.
    fn addr_of(&mut self, ty: &Ty, v: V) -> V {
        if ty.composite() {
            return v;
        }
        let slot = self.temp(8);
        self.store(slot, 0, ty, v);
        slot
    }

    /// Stops the simulation when `v` is not a value of the scalar subtype `target`: for
    /// an integer or an enumeration, two instructions and a call that is made only to
    /// stop. Nothing for a value known to fit: a constant in the range, or the object
    /// `value` when it is of that subtype.
    // shortcut: scalars only; the elements of a composite value are not checked one by
    // one, nor are the subtypes of a physical type.
    fn in_range(&mut self, target: &Ty, value: Option<&SyntaxNode>, ty: &Ty, v: V) {
        let object = value.is_some_and(|n| matches!(n.kind(), K::NAME | K::SELECTED_NAME));
        let (left, right) = match (target, ty) {
            _ if self.cx.texts_only => return,
            (Ty::Real(l, r), _) => {
                // An object of the same subtype holds a value of it.
                let same = matches!(ty, Ty::Real(a, b) if (a, b) == (l, r)) && object;
                if !same && (*l, *r) != (f64::MIN.to_bits() as i64, f64::MAX.to_bits() as i64) {
                    let args = [v, V::K(*l), V::K(*r), V::K(self.loc)];
                    self.call(rt::rt_real_range as *const () as usize, &args);
                }
                return;
            }
            (Ty::Int(l, r), Ty::Int(a, b)) if (a, b) == (l, r) && object => return,
            (Ty::Enum(_, l, r), Ty::Enum(_, a, b)) if (a, b) == (l, r) && object => return,
            (Ty::Time(l, r), Ty::Time(a, b)) if (a, b) == (l, r) && object => return,
            // shortcut: a time out of range is printed in femtoseconds, as an integer;
            // print it with its unit when someone reads that message often.
            (Ty::Int(l, r) | Ty::Time(l, r), _) => (*l, *r),
            (Ty::Enum(_, l, r), _) => (*l as i64, *r as i64),
            _ => return,
        };
        let (lo, hi) = (left.min(right), left.max(right));
        let whole = [(i64::MIN, i64::MAX), (0, 255)].contains(&(lo, hi));
        if whole || matches!(v, V::K(k) if (lo..=hi).contains(&k)) {
            return;
        }
        let x = self.val(v);
        let from_low = self.b.ins().iadd_imm(x, lo.wrapping_neg());
        let span = hi.wrapping_sub(lo);
        let out = (self.b.ins()).icmp_imm(IntCC::UnsignedGreaterThan, from_low, span);
        let (stop, next) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(out, stop, &[], next, &[]);
        self.b.switch_to_block(stop);
        self.b.set_cold_block(stop);
        let args = [V::S(x), V::K(left), V::K(right), V::K(self.loc)];
        self.call(rt::rt_range as *const () as usize, &args);
        self.jump_to_new(next);
    }

    /// `pos`, checked to be in `0..len`; the call that stops the run is out of the way.
    fn index(&mut self, pos: V, len: V) -> V {
        let (p, l) = (self.val(pos), self.val(len));
        let out = self.b.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, p, l);
        let (stop, next) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(out, stop, &[], next, &[]);
        self.b.switch_to_block(stop);
        self.b.set_cold_block(stop);
        self.call(
            rt::rt_index as *const () as usize,
            &[V::S(p), V::S(l), V::K(self.loc)],
        );
        self.jump_to_new(next);
        V::S(p)
    }

    fn branch(&mut self, cond: V, then: Block, other: Block) {
        let c = self.val(cond);
        self.b.ins().brif(c, then, &[], other, &[]);
    }

    /// The type of an expression where it stands, with code that never runs: it goes to
    /// a block that nothing jumps to, so it may use the values of the code around.
    fn type_of(&mut self, n: &SyntaxNode, want: Option<&Ty>) -> R<Ty> {
        if let (None, Some(ty)) = (want, self.result_ty(n)) {
            return Ok(ty);
        }
        let (next, aside) = (self.b.create_block(), self.b.create_block());
        self.b.ins().jump(next, &[]);
        self.b.switch_to_block(aside);
        let (reads, temps, dead, frames) =
            (self.reads.len(), self.temps, self.dead, self.frames.len());
        let ty = self.expr(n, want).map(|(ty, _)| ty);
        self.reads.truncate(reads);
        self.frames.truncate(frames);
        (self.temps, self.dead) = (temps, dead);
        let zero = self.b.ins().iconst(I64, 0);
        self.b.ins().return_(&[zero]);
        self.b.switch_to_block(next);
        ty
    }

    /// The type that a call of a function or operator of the design returns, from its
    /// declaration alone: its body is not compiled for that. The bounds are not known.
    fn result_ty(&mut self, n: &SyntaxNode) -> Option<Ty> {
        let user = |fx: &Self, t: &SyntaxToken| -> Option<Vec<DeclId>> {
            let ids = fx.targets(t);
            let all = !ids.is_empty()
                && ids.iter().all(|d| {
                    fx.cx.std_name(*d).is_none()
                        && (fx.cx.an.decl(*d)).is_some_and(|x| x.kind == DeclKind::Function)
                });
            all.then_some(ids)
        };
        let candidate = match n.kind() {
            K::PAREN_EXPR => return self.result_ty(&n.children().next()?),
            K::CALL_EXPR => {
                let head = n.children().next()?;
                let ids = user(self, &last_ident(&head)?)?;
                self.overload(n, &ids, &elements(n)).ok()??
            }
            K::BINARY_EXPR | K::UNARY_EXPR => {
                let ids = user(self, &tokens(n).next()?)?;
                let operands: Vec<SyntaxNode> = n.children().collect();
                self.overload_of(n, &ids, &operands, true, false).ok()??
            }
            _ => return None,
        };
        self.returned(n, candidate.0, &candidate.1)
    }

    /// The type that the function of this body returns, called at `n`.
    fn returned(&mut self, n: &SyntaxNode, file: FileId, body: &SyntaxNode) -> Option<Ty> {
        let mark = after(&body.children().next()?, K::RETURN_KW)?;
        let inst = self.callee_instance(n, file, body).ok()?;
        let outer = inst.map(|(g, inst)| (g, self.cx.cur_inst.insert(g, inst)));
        let ty = self.in_file(file, |fx| match fx.target(&mark) {
            Some((d, _)) => fx.mark(d),
            None => Err("no type".into()),
        });
        match outer {
            Some((g, Some(o))) => self.cx.cur_inst.insert(g, o),
            Some((g, None)) => self.cx.cur_inst.remove(&g),
            None => None,
        };
        ty.ok()
    }

    fn jump_to_new(&mut self, target: Block) {
        self.b.ins().jump(target, &[]);
        self.b.switch_to_block(target);
    }

    // Types.

    /// Whether a type is `line` of std.textio: a pointer to a string.
    fn is_line(&self, ty: &Ty) -> bool {
        matches!(ty, Ty::Acc(d) if self.cx.std_name(*d) == Some("line"))
    }

    fn bool_ty(&self) -> Ty {
        Ty::Enum(self.cx.boolean, 0, 255)
    }

    /// The type a type mark denotes.
    /// `mark` for the type that the name `n` means: one of a generic package is that of
    /// the instance.
    fn mark_at(&mut self, n: &SyntaxNode, d: DeclId) -> R<Ty> {
        let Some(g) = self.cx.generic_of(d) else {
            return self.mark(d);
        };
        let inst = self.instance_for(n, g)?;
        self.cx.last_inst = Some((g, inst));
        let outer = self.cx.cur_inst.insert(g, inst);
        let ty = self.mark(d);
        match outer {
            Some(o) => self.cx.cur_inst.insert(g, o),
            None => self.cx.cur_inst.remove(&g),
        };
        ty
    }

    fn mark(&mut self, d: DeclId) -> R<Ty> {
        let decl = self.cx.decl(d)?;
        if decl.kind == DeclKind::GenericType {
            // A generic of a package: the type that the instance gives it, read where the
            // instance is written, outside the package.
            let g = (self.cx.generic_of(d)).ok_or("a generic that is a type, outside a package")?;
            let inst = self.cx.cur_inst.get(&g).copied();
            let actual = inst.and_then(|inst| self.generic_actual(inst, &decl.name));
            let Some((file, actual)) = actual else {
                return Err(format!(
                    "no instance of the package gives a type to the generic `{}`",
                    decl.name
                ));
            };
            let outer = self.cx.cur_inst.remove(&g);
            let ty = self.in_file(file, |fx| fx.marked(&actual));
            self.cx.cur_inst.extend(outer.map(|o| (g, o)));
            return ty;
        }
        let node = self.decl_node(decl, &[K::TYPE_DECL, K::SUBTYPE_DECL, K::ALIAS_DECL])?;
        self.in_file(decl.file, |fx| {
            if node.kind() == K::ALIAS_DECL {
                // `alias t is some_type;`
                let named = after(&node, K::IS_KW).and_then(|named| fx.target(&named));
                return match named {
                    Some((named, _)) => fx.mark(named),
                    None => fx.err(&node, "this alias names no type"),
                };
            }
            if node.kind() == K::SUBTYPE_DECL {
                let ind = child(&node, K::SUBTYPE_INDICATION)
                    .ok_or("internal: subtype without indication")?;
                return fx.subtype(&ind);
            }
            let Some(def) = node.children().next() else {
                // `type t;`: the declaration that completes it comes later in the same part.
                let name = idents(&node)
                    .next()
                    .map(|t| identifier_key(t.text()).to_string());
                let full = node
                    .parent()
                    .into_iter()
                    .flat_map(|p| p.children())
                    .find(|c| {
                        c.kind() == K::TYPE_DECL
                            && c.children()
                                .next()
                                .is_some_and(|d| d.kind() != K::PROTECTED_TYPE_BODY)
                            && idents(c)
                                .next()
                                .map(|t| identifier_key(t.text()).to_string())
                                == name
                    });
                let id = full.as_ref().and_then(|f| idents(f).next());
                let id = id.ok_or("this type is never completed")?;
                let full = fx.decl_at(&id)?;
                return fx.mark(full);
            };
            match def.kind() {
                K::ENUM_TYPE_DEF => Ok(Ty::Enum(d, 0, 255)),
                K::PHYSICAL_TYPE_DEF => Ok(TIME),
                K::RANGE_TYPE_DEF => {
                    let Some(range) = def.descendants().find(|c| c.kind() == K::RANGE_EXPR) else {
                        // `type index is range table'range`.
                        return match def.children().next().map(|r| fx.range(&r)) {
                            Some(Ok((V::K(left), _, V::K(right)))) => Ok(Ty::Int(left, right)),
                            _ => fx.unsupported(&def, "this range type"),
                        };
                    };
                    let Some(left) = range.children().next() else {
                        return fx.err(&def, "empty range");
                    };
                    // A right bound that only the simulation knows is not checked.
                    let right = range.children().nth(1).and_then(|r| fx.kint(&r).ok());
                    let right = right.unwrap_or(i64::MAX);
                    match fx.expr(&left, None) {
                        // `integer` is 32 bits wide, as in ModelSim, whatever the bundled package says.
                        // shortcut: arithmetic is done on 64 bits without an overflow check.
                        Ok((Ty::Int(..), _)) if fx.cx.std_name(d) == Some("integer") => {
                            Ok(Ty::Int(i32::MIN as i64, i32::MAX as i64))
                        }
                        Ok((Ty::Int(..), V::K(left))) => Ok(Ty::Int(left, right)),
                        // shortcut: every floating point type is `real`, without its range.
                        Ok((Ty::Real(..), _)) => Ok(REAL),
                        _ => fx.unsupported(&def, "this range type"),
                    }
                }
                K::ARRAY_TYPE_DEF => {
                    let elem = def
                        .children()
                        .filter(|c| c.kind() == K::SUBTYPE_INDICATION)
                        .last();
                    let elem = fx.subtype(&elem.ok_or("internal: array without element type")?)?;
                    // An index may be a subtype indication too: `positive range 1 to 8`.
                    let mut indexes: Vec<_> = def.children().collect();
                    indexes.pop();
                    // Several dimensions are an array of arrays: the last index is the innermost.
                    let mut ty = elem;
                    for index in indexes.iter().rev() {
                        let (left, down, len) = match index.kind() {
                            // `positive range <>`: a value without bounds of its own, such
                            // as an aggregate, starts at the left bound of the index subtype.
                            K::INDEX_SUBTYPE_DEF => {
                                let mark = index.children().next();
                                let left = match mark.map(|m| fx.marked(&m)) {
                                    Some(Ok(Ty::Int(left, _))) => left,
                                    _ => 0,
                                };
                                (left, false, UNCONSTRAINED)
                            }
                            _ => fx.krange(index)?,
                        };
                        ty = Ty::Arr(Rc::new(Arr {
                            base: d,
                            elem: ty,
                            left,
                            down,
                            len,
                            dynamic: 0,
                        }));
                    }
                    Ok(ty)
                }
                K::ACCESS_TYPE_DEF => Ok(Ty::Acc(d)),
                K::PROTECTED_TYPE_DEF => Ok(Ty::Prot(d)),
                // The type of the values is read where the file is used: `file_elem`.
                K::FILE_TYPE_DEF => Ok(Ty::File),
                K::RECORD_TYPE_DEF => {
                    let (mut fields, mut off) = (vec![], 0);
                    for el in def.children().filter(|c| c.kind() == K::ELEMENT_DECL) {
                        let ind = child(&el, K::SUBTYPE_INDICATION)
                            .ok_or("internal: element without a subtype")?;
                        let ty = fx.subtype(&ind)?;
                        for id in child(&el, K::IDENT_LIST).iter().flat_map(idents) {
                            fields.push((identifier_key(id.text()).to_string(), off, ty.clone()));
                            // An element of any length has no size until a subtype or
                            // an actual gives one: the offsets are those of that type.
                            if ty.constrained() {
                                off += ty.size();
                            }
                        }
                    }
                    Ok(Ty::Rec(Rc::new(Rec { base: d, fields })))
                }
                _ => fx.unsupported(&def, "this kind of type"),
            }
        })
    }

    fn subtype(&mut self, ind: &SyntaxNode) -> R<Ty> {
        let Some(inner) = ind
            .children()
            .find(|c| !matches!(c.kind(), K::RESOLUTION_INDICATION | K::RANGE_CONSTRAINT))
        else {
            return self.err(ind, "missing type mark");
        };
        let mut ty = self.marked(&inner)?;
        let parent = ty.clone();
        // A subtype of an enumeration or of real starts from the left bound of its range.
        if let (Ty::Enum(..) | Ty::Real(..) | Ty::Time(..), Some(_)) =
            (&ty, child(ind, K::RANGE_CONSTRAINT))
            && let Ok((V::K(left), _, V::K(right))) = self.range(ind)
        {
            ty = match ty {
                Ty::Enum(d, ..) => Ty::Enum(d, left as u8, right as u8),
                Ty::Time(..) => Ty::Time(left, right),
                _ => Ty::Real(left, right),
            };
        }
        if let (Ty::Int(..), Some(rc)) = (&ty, child(ind, K::RANGE_CONSTRAINT)) {
            let range = rc.descendants().find(|c| c.kind() == K::RANGE_EXPR);
            if let Some(left) = range.as_ref().and_then(|r| r.children().next()) {
                // A right bound that only the simulation knows is not checked.
                let right = range.as_ref().and_then(|r| r.children().nth(1));
                let right = right.and_then(|r| self.kint(&r).ok());
                ty = Ty::Int(self.kint(&left)?, right.unwrap_or(i64::MAX));
            } else if let Some(named) = rc.children().next() {
                // `integer range table'range`.
                let (left, down, len) = self.krange(&named)?;
                let span = len as i64 - 1;
                ty = Ty::Int(left, if down { left - span } else { left + span });
            }
        }
        // A range that elaboration knows must be null or within the range of its type mark.
        if let Some(re) = child(ind, K::RANGE_CONSTRAINT)
            .and_then(|rc| rc.descendants().find(|c| c.kind() == K::RANGE_EXPR))
            && !matches!(ty, Ty::Int(_, i64::MAX))
            && let Some(((l, r), (a, b))) = bounds_f64(&ty).zip(bounds_f64(&parent))
        {
            let null = if has(&re, K::DOWNTO_KW) { l < r } else { l > r };
            let (lo, hi) = (a.min(b), a.max(b));
            if !null && !((lo..=hi).contains(&l) && (lo..=hi).contains(&r)) {
                // shortcut: bounds of an enumeration are printed as positions.
                let (to, way) = (re.text().to_string(), if a > b { "downto" } else { "to" });
                let from = inner.text().to_string();
                let msg = format!(
                    "range {} is not within {} ({a} {way} {b})",
                    to.trim(),
                    from.trim()
                );
                return self.err(&re, &msg);
            }
        }
        Ok(ty)
    }

    /// The type that a type mark with its constraints means: `t`, `t(0 to 3)`.
    fn marked(&mut self, inner: &SyntaxNode) -> R<Ty> {
        // `t(0 to 3)`, and `t(0 to 3)(7 downto 0)` when the elements are arrays of any
        // length: the constraints from the outside in.
        let (mut mark, mut constraints) = (inner.clone(), vec![]);
        while mark.kind() == K::CALL_EXPR {
            // `t(0 to 1, 0 to 2)`: one range for each dimension.
            constraints.splice(0..0, args(&mark).into_iter().map(Some));
            mark = mark.children().next().unwrap_or(mark.clone());
        }
        // `x'subtype`: the type of the object, with its bounds.
        if mark.kind() == K::ATTRIBUTE_NAME
            && (mark.last_token()).is_some_and(|t| t.text().eq_ignore_ascii_case("subtype"))
            && let Some(prefix) = mark.children().next()
        {
            return self.type_of(&prefix, None);
        }
        let Some((d, _)) = self.target(&mark) else {
            return self.err(&mark, "unknown type");
        };
        let mut ty = self.mark_at(&mark, d)?;
        if let Ty::Rec(r) = &ty {
            let given: Vec<SyntaxNode> = constraints.into_iter().flatten().collect();
            return self.constrain_record(&r.clone(), &given);
        }
        if let [first, rest @ ..] = constraints.as_slice() {
            ty = self.constrain(&ty, first.as_ref(), rest)?;
        }
        Ok(ty)
    }

    /// `rec(a(7 downto 0), b(0 to 3), c(d(1 to 2)))`: a constraint for each named element,
    /// those of an element that is a record written the same way.
    fn constrain_record(&mut self, r: &Rec, constraints: &[SyntaxNode]) -> R<Ty> {
        let (mut fields, mut off) = (r.fields.clone(), 0);
        for c in constraints {
            let name = c.children().next().map(|n| n.text().to_string());
            let key = name
                .as_deref()
                .map(|n| identifier_key(n.trim()).to_string());
            let Some(f) = fields.iter_mut().find(|f| Some(&f.0) == key.as_ref()) else {
                return self.err(c, "constraint on what is not an element of the record");
            };
            if let Ty::Rec(inner) = &f.2 {
                f.2 = self.constrain_record(&inner.clone(), &args(c))?;
                continue;
            }
            let ranges: Vec<_> = args(c).into_iter().map(Some).collect();
            let [first, rest @ ..] = ranges.as_slice() else {
                return self.err(c, "missing constraint");
            };
            f.2 = self.constrain(&f.2.clone(), first.as_ref(), rest)?;
        }
        for f in &mut fields {
            f.1 = off;
            if f.2.constrained() {
                off += f.2.size();
            }
        }
        Ok(Ty::Rec(Rc::new(Rec {
            base: r.base,
            fields,
        })))
    }

    /// An array type with a range for its index, and others for the indexes of its elements.
    fn constrain(
        &mut self,
        ty: &Ty,
        c: Option<&SyntaxNode>,
        inner: &[Option<SyntaxNode>],
    ) -> R<Ty> {
        // The elements of the array are records: the constraints left are for their elements.
        if let Ty::Rec(r) = ty {
            let given = c.into_iter().chain(inner.iter().flatten()).cloned();
            return self.constrain_record(&r.clone(), &given.collect::<Vec<_>>());
        }
        // shortcut: `ptr(0 to 3)`, the constraint of an access subtype, is taken without
        // checking the bounds of what it points to; check on assignment when asked for.
        if let Ty::Acc(_) = ty {
            return Ok(ty.clone());
        }
        let (Some(a), Some(c)) = (ty.arr(), c) else {
            return match c {
                Some(c) => self.err(c, "constraint on a type that is not an array"),
                None => Err("internal: empty constraint".into()),
            };
        };
        // The elements first: the array is made of them.
        let mut a = a.clone();
        if let [first, rest @ ..] = inner {
            a.elem = self.constrain(&a.elem.clone(), first.as_ref(), rest)?;
        }
        let a = &a;
        Ok(match self.krange(c) {
            Ok((left, down, len)) => a.with(left, down, len),
            Err(e) if self.frames.is_empty() && !self.heap => return Err(e),
            // In a subprogram, bounds may depend on what the code computes.
            Err(_) => {
                let (l, down, r) = self.range(c)?;
                let len = match down {
                    true => self.ibin(Op::Sub, l, r),
                    false => self.ibin(Op::Sub, r, l),
                };
                let len = self.ibin(Op::Add, len, V::K(1));
                let len = self.call(
                    rt::rt_slice as *const () as usize,
                    &[V::K(0), len, len, V::K(self.loc)],
                );
                self.sized(a, l, down, len)
            }
        })
    }

    /// The range of the integer type or subtype that `n` names: `natural`, or a
    /// `subtype index is integer range 7 downto 0`.
    fn type_range(&mut self, n: &SyntaxNode) -> R<Option<(V, bool, V)>> {
        let Some((d, decl)) = self.target(n) else {
            return Ok(None);
        };
        if !matches!(
            decl.kind,
            DeclKind::Type | DeclKind::IncompleteType | DeclKind::Subtype | DeclKind::GenericType
        ) {
            return Ok(None);
        }
        if self.cx.std_name(d) == Some("integer") {
            // 32 bits wide, as in ModelSim, whatever the bundled package says.
            let (low, high) = (i32::MIN as i64, i32::MAX as i64);
            return Ok(Some((V::K(low), false, V::K(high))));
        }
        let node = self.decl_node(decl, &[K::SUBTYPE_DECL, K::TYPE_DECL])?;
        self.in_file(decl.file, |fx| {
            if node.descendants().any(|c| c.kind() == K::RANGE_EXPR) {
                // Through the indication, which types the bounds of an enumeration.
                let whole = child(&node, K::SUBTYPE_INDICATION);
                let range = whole.or(node.descendants().find(|c| c.kind() == K::RANGE_EXPR));
                return fx.range(&range.unwrap()).map(Some);
            }
            // `type index is range table'range`.
            if let Some(range) = child(&node, K::RANGE_TYPE_DEF).and_then(|d| d.children().next()) {
                return fx.range(&range).map(Some);
            }
            // A subtype without a range of its own has the one of its type.
            let mark = child(&node, K::SUBTYPE_INDICATION).and_then(|i| i.children().next());
            match mark {
                Some(mark) => fx.type_range(&mark),
                None => Ok(None),
            }
        })
    }

    /// The type of an attribute's prefix: a type mark or an object.
    fn prefix_ty(&mut self, n: &SyntaxNode) -> R<Ty> {
        // `t'base`: the type without the range of the subtype.
        // shortcut: the base of an integer type of the design is taken as `integer`.
        if n.kind() == K::ATTRIBUTE_NAME
            && attr_name(n) == "base"
            && let Some(inner) = n.children().next()
        {
            return Ok(match self.prefix_ty(&inner)? {
                Ty::Int(..) => Ty::Int(i32::MIN as i64, i32::MAX as i64),
                Ty::Enum(d, ..) => Ty::Enum(d, 0, 255),
                Ty::Real(..) => REAL,
                ty => ty,
            });
        }
        match self.target(n) {
            Some((d, decl))
                if matches!(
                    decl.kind,
                    DeclKind::Type
                        | DeclKind::IncompleteType
                        | DeclKind::Subtype
                        | DeclKind::GenericType
                ) && n.kind() != K::CALL_EXPR =>
            {
                self.mark_at(n, d)
            }
            _ => {
                // The type of an object is known whatever its value is.
                let tainted = self.cx.probe.as_ref().map(|p| p.1);
                let mut p = self.place(n)?;
                // `p'length` is that of the array that `p` points to.
                if matches!(p.ty, Ty::Acc(_)) {
                    p = self.deref(n, p)?;
                }
                let ty = p.ty;
                // Unless the code computes its bounds.
                if let (Some(probe), Some(tainted), false) =
                    (&mut self.cx.probe, tainted, ty.dynamic())
                {
                    probe.1 = tainted;
                }
                Ok(ty)
            }
        }
    }

    /// The type of the prefix of an attribute, or with `m'length(2)` the type of the
    /// elements along that dimension.
    fn dim_ty(&mut self, attribute: &SyntaxNode, args: &[SyntaxNode]) -> R<Ty> {
        let prefix = attribute
            .children()
            .next()
            .ok_or("internal: attribute without prefix")?;
        let mut ty = self.prefix_ty(&prefix)?;
        if let [dim] = args {
            for _ in 1..self.kint(dim)? {
                ty = match ty.arr() {
                    Some(a) => a.elem.clone(),
                    None => return self.err(attribute, "no such dimension"),
                };
            }
        }
        Ok(ty)
    }

    /// A range: left bound, whether it descends, right bound.
    fn range(&mut self, n: &SyntaxNode) -> R<(V, bool, V)> {
        match n.kind() {
            K::RANGE_EXPR => {
                let mut bounds = n.children();
                let (Some(l), Some(r)) = (bounds.next(), bounds.next()) else {
                    return self.err(n, "incomplete range");
                };
                Ok((
                    self.expr(&l, None)?.1,
                    has(n, K::DOWNTO_KW),
                    self.expr(&r, None)?.1,
                ))
            }
            // `m'range(2)`: the range of a dimension.
            K::CALL_EXPR
                if n.children()
                    .next()
                    .is_some_and(|h| h.kind() == K::ATTRIBUTE_NAME) =>
            {
                let head = n.children().next().unwrap();
                let ty = self.dim_ty(&head, &args(n))?;
                let Some(a) = ty.arr() else {
                    return self.err(n, "'range of something that is not an array");
                };
                let down = a.down;
                let (left, right, _) = self.bounds(a);
                let name = attr_name(&head);
                let name = name.as_str();
                if !matches!(name, "range" | "reverse_range") {
                    return self.err(n, "expected a range");
                }
                self.counted_up(a);
                match name {
                    "range" => Ok((left, down, right)),
                    _ => Ok((right, !down, left)),
                }
            }
            K::ATTRIBUTE_NAME => {
                let attr = attr_name(n);
                let prefix = n
                    .children()
                    .next()
                    .ok_or("internal: attribute without prefix")?;
                let ty = self.prefix_ty(&prefix)?;
                let Some(a) = ty.arr() else {
                    return self.err(n, "'range of something that is not an array");
                };
                let down = a.down;
                let (left, right, _) = self.bounds(a);
                let name = attr.as_str();
                if !matches!(name, "range" | "reverse_range") {
                    return self.err(n, "expected a range");
                }
                self.counted_up(a);
                match name {
                    "range" => Ok((left, down, right)),
                    _ => Ok((right, !down, left)),
                }
            }
            K::SUBTYPE_INDICATION => {
                // `natural range 0 to 7`, `integer range v'range`, or a type mark.
                let ranged = |c: &SyntaxNode| {
                    c.kind() == K::ATTRIBUTE_NAME && attr_name(c).ends_with("range")
                };
                let inner = n
                    .descendants()
                    .find(|c| c.kind() == K::RANGE_EXPR)
                    .or(n.descendants().find(ranged))
                    .or(n.children().next());
                let Some(inner) = inner else {
                    return self.err(n, "empty range");
                };
                // `bit range '0' to '1'`: the bounds are of the type that is named.
                let mut marks = n
                    .children()
                    .filter(|c| c.kind() != K::RESOLUTION_INDICATION);
                let mark = marks.next().filter(|m| *m != inner);
                let bounds: Vec<_> = inner.children().collect();
                if let (K::RANGE_EXPR, Some(mark), [l, r]) = (inner.kind(), mark, &bounds[..])
                    && let Ok(ty @ Ty::Enum(..)) = self.prefix_ty(&mark)
                {
                    let (l, r) = (self.expr(l, Some(&ty))?.1, self.expr(r, Some(&ty))?.1);
                    return Ok((l, has(&inner, K::DOWNTO_KW), r));
                }
                self.range(&inner)
            }
            K::NAME | K::SELECTED_NAME => match self.prefix_ty(n)? {
                Ty::Enum(d, ..) => match self.type_range(n)? {
                    // `subtype low is character range 'a' to 'd'`.
                    Some(range) => Ok(range),
                    None => Ok((V::K(0), false, V::K(self.cx.literals(d)?.len() as i64 - 1))),
                },
                Ty::Int(..) => match self.type_range(n)? {
                    Some(range) => Ok(range),
                    None => self.unsupported(n, "a range given by this name"),
                },
                _ => self.unsupported(n, "a range given by this type"),
            },
            _ => self.unsupported(n, "this kind of range"),
        }
    }

    /// The type of the values of a range, when it is an enumeration: what the parameter of
    /// a loop over it is.
    fn range_ty(&mut self, n: &SyntaxNode) -> Option<Ty> {
        let ty = match n.kind() {
            K::RANGE_EXPR => (n.children()).find_map(|bound| self.type_of(&bound, None).ok()),
            K::SUBTYPE_INDICATION => {
                let mark = n.children().find(|c| c.kind() == K::NAME)?;
                self.prefix_ty(&mark).ok()
            }
            K::NAME | K::SELECTED_NAME => self.prefix_ty(n).ok(),
            K::ATTRIBUTE_NAME => {
                let ty = self.prefix_ty(&n.children().next()?).ok()?;
                self.index_ty(ty.arr()?)
            }
            _ => None,
        };
        ty.filter(|ty| matches!(ty, Ty::Enum(..)))
    }

    /// A static range: left bound, direction, length.
    fn krange(&mut self, n: &SyntaxNode) -> R<(i64, bool, u32)> {
        let (l, down, r) = self
            .statics(n, |fx| {
                let (l, down, r) = fx.range(n)?;
                Ok((down, [l, r]))
            })
            .map(|(down, [l, r])| (l, down, r))?;
        Ok((
            l,
            down,
            (if down { l - r } else { r - l } + 1).max(0) as u32,
        ))
    }

    /// The type of the index of an array type, when it is an enumeration: what a
    /// character literal used as an index is.
    fn index_ty(&mut self, a: &Arr) -> Option<Ty> {
        let decl = self.cx.decl(a.base).ok()?;
        let node = self.decl_node(decl, &[K::TYPE_DECL]).ok()?;
        let def = child(&node, K::ARRAY_TYPE_DEF)?;
        // Several dimensions are nested arrays of the same declaration: `a` is as
        // many indexes from the end as it has such arrays inside, itself counted.
        let (mut inside, mut at) = (1, a);
        while let Ty::Arr(e) = &at.elem
            && e.base == a.base
        {
            (inside, at) = (inside + 1, e);
        }
        let indexes = def.children().count() - 1;
        let index = def.children().nth(indexes.checked_sub(inside)?)?;
        let name = (index.descendants().chain([index.clone()]))
            .find(|c| matches!(c.kind(), K::NAME | K::SELECTED_NAME))?;
        let ty = self.in_file(decl.file, |fx| match fx.target(&name) {
            Some((d, x))
                if matches!(
                    x.kind,
                    DeclKind::Type | DeclKind::Subtype | DeclKind::GenericType
                ) =>
            {
                fx.mark(d)
            }
            _ => Err("not a type".into()),
        });
        ty.ok().filter(|ty| matches!(ty, Ty::Enum(..)))
    }

    /// An index known at elaboration, of the array type `a`.
    fn kindex(&mut self, n: &SyntaxNode, a: &Arr) -> R<i64> {
        let hint = if needs_ctx(n) { self.index_ty(a) } else { None };
        self.statics(n, |fx| Ok(((), [fx.expr(n, hint.as_ref())?.1])))
            .map(|((), [k])| k)
    }

    fn kint(&mut self, n: &SyntaxNode) -> R<i64> {
        self.statics(n, |fx| Ok(((), [fx.expr(n, None)?.1])))
            .map(|((), [k])| k)
    }

    /// Values that must be known at elaboration. What is not a constant of
    /// the code (a function call, say) is computed by running it now.
    fn statics<T, const N: usize>(
        &mut self,
        n: &SyntaxNode,
        values: impl FnOnce(&mut Fx) -> R<(T, [V; N])>,
    ) -> R<(T, [i64; N])> {
        let known = |vals: [V; N]| match vals.map(|v| if let V::K(k) = v { Some(k) } else { None })
        {
            ks if ks.iter().all(|k| k.is_some()) => Some(ks.map(|k| k.unwrap())),
            _ => None,
        };
        let outer = self.cx.probe.replace((HashSet::new(), false));
        let result = scratch(self.cx, |fx| {
            let (out, vals) = values(fx)?;
            if let Some(ks) = known(vals) {
                return Ok(((out, ks, 0), false));
            }
            if fx.cx.probe.as_ref().is_some_and(|p| p.1) {
                return fx.unsupported(
                    n,
                    "a bound or length that is only known when the simulation runs",
                );
            }
            let slot = fx.cx.k.alloc(8 * N) as i64;
            for (i, v) in vals.into_iter().enumerate() {
                fx.store(V::K(slot), 8 * i as i64, &WORD, v);
            }
            Ok(((out, [0; N], slot), true))
        });
        self.cx.probe = outer;
        let (out, ks, slot) = result?;
        // SAFETY: when not null, `slot` holds the N values the code just stored.
        Ok((
            out,
            if slot == 0 {
                ks
            } else {
                std::array::from_fn(|i| unsafe { *(slot as *const i64).add(i) })
            },
        ))
    }

    // Names.

    /// The history that the kernel keeps of the signal `prefix`, for its attributes: the
    /// track, and the signal that 'delayed (with its `delay`) or 'transaction (`toggle`) is.
    fn history(
        &mut self,
        prefix: &SyntaxNode,
        delay: Option<u64>,
        toggle: bool,
        calm: Option<(u64, bool)>,
    ) -> R<(i64, Place)> {
        let p = self.place(prefix)?;
        let (Some(net), V::K(off)) = (p.sig, p.noff) else {
            return self.unsupported(
                prefix,
                "this attribute of something that is not a whole signal",
            );
        };
        let key = (net, off as u32, p.ty.size(), delay, toggle, calm);
        let (track, made) = match self.cx.tracks.get(&key) {
            Some(found) => *found,
            None => {
                let k = &mut self.cx.k;
                let new = k.track(net, off as usize, p.ty.size() as usize, delay, toggle, calm);
                self.cx.tracks.insert(key, new);
                new
            }
        };
        if made == rt::NONE {
            return Ok((track as i64, p));
        }
        let ty = match (toggle, calm) {
            (true, _) => Ty::Enum(self.cx.bit, 0, 255),
            (_, Some(_)) => self.bool_ty(),
            _ => p.ty,
        };
        let made_at = self.cx.k.nets[made as usize].cur as i64;
        let place = Place {
            sig: Some(made),
            addr: V::K(made_at),
            noff: V::K(0),
            fixed: (0, ty.size()),
            ty,
            konst: None,
            frozen: false,
        };
        Ok((track as i64, place))
    }

    /// The signal that `S'delayed(t)` or `S'transaction` is, if `n` is one.
    fn implicit(&mut self, n: &SyntaxNode) -> R<Option<Place>> {
        let call = n.kind() == K::CALL_EXPR;
        let head = match n.children().next() {
            Some(head) if call => head,
            _ => n.clone(),
        };
        if head.kind() != K::ATTRIBUTE_NAME {
            return Ok(None);
        }
        let Some(prefix) = head.children().next() else {
            return Ok(None);
        };
        let attr = attr_name(&head);
        if matches!(attr.as_str(), "stable" | "quiet") {
            // `S'stable(t)`: a signal that a process may wait on.
            let t = match args(n).as_slice() {
                [t] if call => self.kint(t)?.max(0) as u64,
                _ => 0,
            };
            let calm = Some((t, attr == "quiet"));
            return Ok(Some(self.history(&prefix, None, false, calm)?.1));
        }
        let delay = match (attr.as_str(), call) {
            ("transaction", false) => None,
            ("delayed", false) => Some(0),
            ("delayed", true) => match args(n).as_slice() {
                [t] => Some(self.kint(t)?.max(0) as u64),
                _ => return self.err(n, "'delayed takes one time"),
            },
            _ => return Ok(None),
        };
        Ok(Some(self.history(&prefix, delay, delay.is_none(), None)?.1))
    }

    fn place(&mut self, n: &SyntaxNode) -> R<Place> {
        if matches!(n.kind(), K::ATTRIBUTE_NAME | K::CALL_EXPR)
            && let Some(place) = self.implicit(n)?
        {
            return Ok(place);
        }
        match n.kind() {
            K::PAREN_EXPR => {
                let inner = n.children().next().ok_or("internal: empty parentheses")?;
                self.place(&inner)
            }
            K::SELECTED_NAME if has(n, K::ALL_KW) => {
                let prefix = n.children().next().ok_or("internal: no prefix")?;
                let p = self.place(&prefix)?;
                self.deref(n, p)
            }
            K::SELECTED_NAME if self.target(n).is_none() => {
                // An element of a record.
                let (Some(prefix), Some(field)) = (n.children().next(), last_ident(n)) else {
                    return self.err(n, "malformed name");
                };
                let mut p = self.place(&prefix)?;
                if matches!(p.ty, Ty::Acc(_)) {
                    p = self.deref(n, p)?;
                }
                let Ty::Rec(r) = &p.ty else {
                    return self.err(n, &format!("`{}` is not a record", prefix.text()));
                };
                let key = identifier_key(field.text());
                let Some((_, off, ty)) = r.fields.iter().find(|f| f.0 == *key).cloned() else {
                    return self.err(n, &format!("no element `{}` in this record", field.text()));
                };
                p.addr = self.ibin(Op::Add, p.addr, V::K(off as i64));
                p.noff = self.ibin(Op::Add, p.noff, V::K(off as i64));
                p.ty = ty;
                if let V::K(o) = p.noff {
                    p.fixed = (o as u32, p.ty.size());
                }
                Ok(p)
            }
            K::NAME | K::SELECTED_NAME => {
                let Some((d, decl)) = self.target(n) else {
                    return self.err(n, &format!("unresolved name `{}`", n.text()));
                };
                if let Some(g) = self.cx.generic_of(d) {
                    // Something of a generic package: that of the instance the name means.
                    let inst = self.instance_for(n, g)?;
                    if self.cx.cur_inst.get(&g) != Some(&inst) {
                        let outer = self.cx.cur_inst.insert(g, inst);
                        let place = self.place(n);
                        match outer {
                            Some(o) => self.cx.cur_inst.insert(g, o),
                            None => self.cx.cur_inst.remove(&g),
                        };
                        return place;
                    }
                }
                if decl.kind == DeclKind::Function {
                    // `f.field`: the result of a call without arguments.
                    let (ty, addr) = self.expr(n, None)?;
                    return Ok(Place {
                        sig: None,
                        addr,
                        noff: V::K(0),
                        konst: None,
                        fixed: (0, ty.extent()),
                        frozen: false,
                        ty,
                    });
                }
                if decl.kind == DeclKind::Alias {
                    // The object that the alias names, seen with the bounds the alias gives.
                    let node = self.decl_node(decl, &[K::ALIAS_DECL])?;
                    let Some(named) = after(&node, K::IS_KW) else {
                        return self.err(n, "this alias names nothing");
                    };
                    let ind = child(&node, K::SUBTYPE_INDICATION);
                    return self.in_file(decl.file, |fx| {
                        let mut p = fx.place(&named)?;
                        if let Some(ind) = ind
                            && let ty @ Ty::Arr(_) = fx.subtype(&ind)?
                            && let (Some(new), Some(old)) = (ty.arr(), p.ty.arr())
                        {
                            if (new.dynamic, old.dynamic) != (0, 0) {
                                // Bounds that the code computes: as long as what it names.
                                fx.same_size(n, &ty, &p.ty)?;
                                p.ty = ty;
                            } else if new.len == old.len {
                                p.ty = ty;
                            }
                        }
                        Ok(p)
                    });
                }
                let at = |addr: usize, ty: &Ty| Place {
                    sig: None,
                    addr: V::K(addr as i64),
                    noff: V::K(0),
                    ty: ty.clone(),
                    konst: None,
                    fixed: (0, ty.extent()),
                    frozen: false,
                };
                let known = self.cx.scope.get(&d).or(self.cx.global(d)).cloned();
                // What is made now is not the memory of a call of the subprogram being
                // compiled apart, if any: see `Kernel::set_frame`.
                let (first, lazy) = (self.cx.k.allocated(), known.is_none());
                let obj = match known {
                    Some(obj) => obj,
                    None if matches!(decl.kind, DeclKind::Generic { .. })
                        && self.cx.generic_of(d).is_some() =>
                    {
                        self.package_generic(n, d, decl)?
                    }
                    None if decl.kind == DeclKind::Constant => {
                        // A package constant: computed once, at its first use.
                        let mut node = self.decl_node(decl, &[K::CONSTANT_DECL])?;
                        let mut file = decl.file;
                        if after(&node, K::COLON_EQ).is_none() {
                            // A deferred constant: its value is in the package body.
                            let named = |c: &SyntaxNode| {
                                c.kind() == K::CONSTANT_DECL
                                    && (child(c, K::IDENT_LIST).iter().flat_map(idents))
                                        .any(|id| id.text().eq_ignore_ascii_case(&decl.name))
                            };
                            let full = (self.package_body(d)).and_then(|(file, body)| {
                                Some((file, body.children().find(named)?))
                            });
                            let Some(full) = full else {
                                return self
                                    .err(n, "this constant has no value in the package body");
                            };
                            (file, node) = full;
                        }
                        let Some(init) = after(&node, K::COLON_EQ) else {
                            return self.err(n, "this constant has no value");
                        };
                        let obj = self.in_file(file, |fx| {
                            let ind = child(&node, K::SUBTYPE_INDICATION)
                                .ok_or("internal: constant without a subtype")?;
                            let ty = fx.subtype(&ind)?;
                            fx.eager(Some(&ty), &init)
                        })?;
                        self.cx.set_global(d, obj.clone());
                        obj
                    }
                    None if self.cx.std_name(d) == Some("output") => Obj::Const(-1, Ty::File),
                    None if decl.kind == DeclKind::Variable => self.package_variable(d, decl)?,
                    None if decl.kind == DeclKind::File => self.package_file(d, decl)?,
                    None if decl.kind == DeclKind::Signal => self.package_signal(d, decl)?,
                    None if self.cx.texts.contains_key(&d) => {
                        let (ty, v) = self.text_value(n)?;
                        Obj::At(v, ty)
                    }
                    // What names no value: an error of the design, not something missing here.
                    None if matches!(
                        decl.kind,
                        DeclKind::Label
                            | DeclKind::Entity
                            | DeclKind::Architecture
                            | DeclKind::Configuration
                            | DeclKind::Component
                            | DeclKind::Package
                            | DeclKind::PackageBody
                            | DeclKind::Type
                            | DeclKind::Subtype
                            | DeclKind::Procedure
                            | DeclKind::Attribute
                    ) =>
                    {
                        let (name, kind) = (n.text(), decl.kind.describe());
                        let article = if kind.starts_with(['a', 'e']) {
                            "an"
                        } else {
                            "a"
                        };
                        return self.err(
                            n,
                            &format!("`{name}` is {article} {kind}: it has no value to use here"),
                        );
                    }
                    None => {
                        return self
                            .unsupported(n, &format!("`{}` ({})", n.text(), decl.kind.describe()));
                    }
                };
                if lazy {
                    let made = (first, self.cx.k.allocated());
                    self.cx.k.lasting.push(made);
                }
                // A file is open or not as the simulation goes, wherever it was first used.
                let is_file = matches!(&obj, Obj::Mem(_, Ty::File));
                let run_time = matches!(obj, Obj::Sig { .. } | Obj::At(..) | Obj::Via(..))
                    || matches!(obj, Obj::Mem(..)) && (is_file || self.cx.vars.contains(&d));
                if let Some((local, tainted)) = &mut self.cx.probe {
                    *tainted |= run_time && !local.contains(&d);
                    // Its address is a value of the code around, which the code tried here cannot use.
                    if matches!(obj, Obj::At(V::S(_), _) | Obj::Via(..)) && !local.contains(&d) {
                        return Err("not known at elaboration".into());
                    }
                }
                match obj {
                    Obj::Prot(_) => self.err(n, "an object of a protected type is not a value"),
                    Obj::Const(k, ty) => Ok(Place {
                        konst: Some(k),
                        ..at(0, &ty)
                    }),
                    Obj::Mem(addr, ty) => Ok(Place {
                        frozen: !is_file && !self.cx.vars.contains(&d),
                        ..at(addr, &ty)
                    }),
                    Obj::At(addr, ty) => Ok(Place { addr, ..at(0, &ty) }),
                    Obj::Via(cell, ty) => {
                        let addr = self.load_at(V::K(cell as i64), &WORD);
                        Ok(Place { addr, ..at(0, &ty) })
                    }
                    Obj::Sig { net, off, ty } => {
                        let cur = self.cx.k.nets[net as usize].cur as usize;
                        Ok(Place {
                            sig: Some(net),
                            noff: V::K(off as i64),
                            fixed: (off, ty.extent()),
                            ..at(cur + off as usize, &ty)
                        })
                    }
                }
            }
            K::CALL_EXPR => {
                let head = n.children().next().ok_or("internal: call without a name")?;
                // The result of a call, to index or slice: `to_string(x)(1)`.
                let ids = last_ident(&head)
                    .filter(|_| matches!(head.kind(), K::NAME | K::SELECTED_NAME))
                    .map(|t| self.targets(&t))
                    .unwrap_or_default();
                let function = !ids.is_empty()
                    && ids.iter().all(|d| {
                        let kind = self.cx.an.decl(*d).map(|x| x.kind);
                        kind == Some(DeclKind::Function)
                    });
                // `x'attr(1)` for an attribute of the design: its value, indexed below.
                let mut user = match head.children().next() {
                    Some(prefix) if head.kind() == K::ATTRIBUTE_NAME => {
                        self.user_attribute(&prefix, &attr_name(&head))?
                    }
                    _ => None,
                };
                let asked = self.index_call.take() == Some(n.text_range());
                if function && (asked || self.indexes_result(&ids, n, None)) {
                    // `f(1)`: the function called without arguments, then indexed.
                    let (ty, addr) = self.call_function(&head, &ids, None, None)?;
                    if !ty.composite() {
                        return self.err(n, "no function accepts these arguments");
                    }
                    user = Some((ty, addr));
                }
                if user.is_none() && (function || head.kind() == K::ATTRIBUTE_NAME) {
                    let (ty, addr) = self.expr(n, None)?;
                    if !ty.composite() {
                        return self.err(n, "expected a name");
                    }
                    return Ok(Place {
                        sig: None,
                        addr,
                        noff: V::K(0),
                        konst: None,
                        fixed: (0, ty.extent()),
                        // Not frozen: the code computes the result when it runs.
                        frozen: false,
                        ty,
                    });
                }
                let mut p = match user {
                    Some((ty, addr)) => Place {
                        sig: None,
                        addr,
                        noff: V::K(0),
                        konst: None,
                        fixed: (0, ty.extent()),
                        frozen: false,
                        ty,
                    },
                    None => self.place(&head)?,
                };
                if matches!(p.ty, Ty::Acc(_)) {
                    p = self.deref(n, p)?;
                }
                let indexes = args(n);
                // One index for each dimension: `m(i, j)` is `m(i)(j)`.
                for arg in &indexes {
                    let whole = p.ty.clone();
                    let Some(a) = whole.arr().filter(|_| p.konst.is_none()) else {
                        return self.err(n, &format!("`{}` is not an array", head.text()));
                    };
                    let (left, down, len, esize) =
                        (a.left, a.down, a.len as i64, a.elem.extent() as i64);
                    let fixed = a.dynamic == 0;
                    // A slice that moves with a value the code computes; a static one keeps its exact bounds below.
                    let slide = sliding(arg).or_else(|| self.slide(arg)).filter(|_| fixed);
                    let moving = match slide.zip(arg.children().next()) {
                        Some((diff, first)) => Some((diff, self.expr(&first, None)?.1))
                            .filter(|(_, l)| matches!(l, V::S(_))),
                        None => None,
                    };
                    // `v(7 downto 0)`, `v(w'range)`, or `v(index_t)` with the name of a subtype.
                    let subtype = matches!(arg.kind(), K::NAME | K::SELECTED_NAME)
                        && self.target(arg).is_some_and(|(_, decl)| {
                            matches!(
                                decl.kind,
                                DeclKind::Type
                                    | DeclKind::IncompleteType
                                    | DeclKind::Subtype
                                    | DeclKind::GenericType
                            )
                        });
                    let is_range = arg.kind() == K::RANGE_EXPR
                        || subtype
                        || arg.kind() == K::ATTRIBUTE_NAME && self.range(arg).is_ok();
                    if is_range && a.elem.dynamic() {
                        return self.unsupported(
                            n,
                            "a slice of an array whose elements are sized when the simulation runs",
                        );
                    }
                    // The bounds of a slice known now, if they are.
                    let known =
                        match (is_range && fixed && moving.is_none()).then(|| self.krange(arg)) {
                            Some(Ok(range)) => Some(range),
                            _ => None,
                        };
                    let (off, ty) = if let Some((diff, l)) = moving {
                        // `x(i+7 downto i)`: the position is computed by the code, the length is static.
                        let sdown = has(arg, K::DOWNTO_KW);
                        let slen = if sdown { diff } else { -diff } + 1;
                        // A slice longer than the array stops the run, if it gets there
                        // (`rt_index`): such code is often in a loop that never runs.
                        if sdown != down || slen < 1 {
                            return self.err(n, "slice out of the array's range");
                        }
                        let pos = if down {
                            self.ibin(Op::Sub, V::K(left), l)
                        } else {
                            self.ibin(Op::Sub, l, V::K(left))
                        };
                        let pos = self.index(pos, V::K(len - slen + 1));
                        // shortcut: the slice's own bounds are renumbered from 0; carry bounds computed by the
                        // code in the type when 'left or 'range of such a slice is needed.
                        (
                            self.ibin(Op::Mul, pos, V::K(esize)),
                            a.with(if down { slen - 1 } else { 0 }, down, slen as u32),
                        )
                    } else if let Some((l, sdown, slen)) = known {
                        let pos = if down { left - l } else { l - left };
                        if slen > 0 && (sdown != down || pos < 0 || pos + slen as i64 > len) {
                            return self.err(n, "slice out of the array's range");
                        }
                        (V::K(pos * esize), a.with(l, down, slen))
                    } else if is_range {
                        // The code computes the bounds, of the slice or of the array.
                        let (l, sdown, r) = self.range(arg)?;
                        if sdown != down {
                            return self.err(n, "slice in the other direction than the array");
                        }
                        self.counted_up(a);
                        let (left, _, len) = self.bounds(a);
                        let slen = match down {
                            true => self.ibin(Op::Sub, l, r),
                            false => self.ibin(Op::Sub, r, l),
                        };
                        let slen = self.ibin(Op::Add, slen, V::K(1));
                        let pos = match down {
                            true => self.ibin(Op::Sub, left, l),
                            false => self.ibin(Op::Sub, l, left),
                        };
                        // Checks the slice, and gives its length: 0 for a null range.
                        let slen = self.call(
                            rt::rt_slice as *const () as usize,
                            &[pos, slen, len, V::K(self.loc)],
                        );
                        (
                            self.ibin(Op::Mul, pos, V::K(esize)),
                            self.sized(a, l, down, slen),
                        )
                    } else {
                        let elem = a.elem.clone();
                        // `table('x')`: a literal is of the type of the index.
                        let hint = if needs_ctx(arg) {
                            self.index_ty(a)
                        } else {
                            None
                        };
                        let (_, i) = self.expr(arg, hint.as_ref())?;
                        let i = self.mirrored(a, i);
                        let (left, _, len) = self.bounds(a);
                        let pos = if down {
                            self.ibin(Op::Sub, left, i)
                        } else {
                            self.ibin(Op::Sub, i, left)
                        };
                        let pos = match (pos, len) {
                            // In a subprogram the code may never run (a test of the
                            // length before it): the check is left to the run.
                            (V::K(k), V::K(len))
                                if (k < 0 || k >= len) && self.frames.is_empty() =>
                            {
                                return self.err(n, "index out of the array's range");
                            }
                            (V::K(k), V::K(len)) if k >= 0 && k < len => pos,
                            _ => self.index(pos, len),
                        };
                        let each = match elem.dynamic() {
                            true => self.size_v(&elem),
                            false => V::K(esize),
                        };
                        (self.ibin(Op::Mul, pos, each), elem)
                    };
                    p.addr = self.ibin(Op::Add, p.addr, off);
                    p.noff = self.ibin(Op::Add, p.noff, off);
                    p.ty = ty;
                    // A part whose size the code computes: the whole prefix stands for it.
                    let sized = p.ty.arr().is_none_or(|a| a.dynamic == 0);
                    if let (V::K(o), true) = (p.noff, sized) {
                        p.fixed = (o as u32, p.ty.size());
                    }
                }
                Ok(p)
            }
            // `x'attr.field` for an attribute of the design: its value.
            K::ATTRIBUTE_NAME => {
                let user = match n.children().next() {
                    Some(prefix) => self.user_attribute(&prefix, &attr_name(n))?,
                    None => None,
                };
                match user {
                    Some((ty, addr)) if ty.composite() => Ok(Place {
                        sig: None,
                        addr,
                        noff: V::K(0),
                        konst: None,
                        fixed: (0, ty.extent()),
                        frozen: false,
                        ty,
                    }),
                    _ => self.err(n, "expected a name"),
                }
            }
            _ => self.err(n, "expected a name"),
        }
    }

    /// `left - right` of a range whose bounds move together, as in
    /// `(i+1)*W-1 downto i*W`: the length is static though the position is not.
    fn slide(&mut self, range: &SyntaxNode) -> Option<i64> {
        let mut bounds = range.children();
        let (l, r) = (bounds.next()?, bounds.next()?);
        if range.kind() != K::RANGE_EXPR {
            return None;
        }
        let ((mut terms, kl), (right, kr)) = (self.linear(&l)?, self.linear(&r)?);
        for (term, factor) in right {
            *terms.entry(term).or_default() -= factor;
        }
        // Static bounds keep their exact values on the other path.
        let moves = terms.values().all(|f| *f == 0) && !terms.is_empty();
        moves.then_some(kl - kr)
    }

    /// An integer expression as a sum: a factor for each part that the code computes (by its
    /// text, so the same text counts as the same value), and what is known at elaboration.
    fn linear(&mut self, n: &SyntaxNode) -> Option<(HashMap<String, i64>, i64)> {
        let kids: Vec<SyntaxNode> = n.children().collect();
        match (n.kind(), kids.as_slice()) {
            (K::PAREN_EXPR, [inner]) => self.linear(inner),
            (K::BINARY_EXPR, [a, b]) if has(n, K::PLUS) || has(n, K::MINUS) => {
                let sign = if has(n, K::PLUS) { 1 } else { -1 };
                let ((mut terms, ka), (right, kb)) = (self.linear(a)?, self.linear(b)?);
                for (term, factor) in right {
                    *terms.entry(term).or_default() += sign * factor;
                }
                Some((terms, ka + sign * kb))
            }
            (K::BINARY_EXPR, [a, b]) if has(n, K::STAR) => {
                let (a, b) = (self.linear(a)?, self.linear(b)?);
                let (by, (terms, k)) = match (a.0.is_empty(), b.0.is_empty()) {
                    (true, _) => (a.1, b),
                    (_, true) => (b.1, a),
                    _ => return None,
                };
                let terms = terms.into_iter().map(|(t, f)| (t, f.wrapping_mul(by)));
                Some((terms.collect(), k.wrapping_mul(by)))
            }
            _ => match self.kint(n) {
                Ok(k) => Some((HashMap::new(), k)),
                Err(_) => {
                    let text: String = n.text().to_string().split_whitespace().collect();
                    Some((HashMap::from([(text.to_ascii_lowercase(), 1)]), 0))
                }
            },
        }
    }

    /// The bytes of a net that a name stands for: those of its longest static prefix.
    fn span(&self, p: &Place, net: u32) -> (u32, u32, u32) {
        (net, p.fixed.0, p.fixed.1)
    }

    fn signal(&mut self, n: &SyntaxNode) -> R<(Place, u32)> {
        let p = self.place(n)?;
        match p.sig {
            Some(net) => {
                self.reads.push(self.span(&p, net));
                Ok((p, net))
            }
            None => self.err(n, &format!("`{}` is not a signal", n.text())),
        }
    }

    fn load(&mut self, p: &Place) -> (Ty, V) {
        if let Some(k) = p.konst {
            return (p.ty.clone(), V::K(k));
        }
        if let Some(net) = p.sig {
            self.reads.push(self.span(p, net));
        }
        if let (true, V::K(addr), false) = (p.frozen, p.addr, p.ty.composite()) {
            // SAFETY: the address is inside a constant that elaboration already filled.
            let k = unsafe {
                if p.ty.size() == 1 {
                    *(addr as *const u8) as i64
                } else {
                    *(addr as *const i64)
                }
            };
            return (p.ty.clone(), V::K(k));
        }
        let v = if p.ty.composite() {
            p.addr
        } else {
            self.load_at(p.addr, &p.ty)
        };
        (p.ty.clone(), v)
    }

    // Expressions.

    fn expr(&mut self, n: &SyntaxNode, want: Option<&Ty>) -> R<(Ty, V)> {
        match n.kind() {
            K::PAREN_EXPR => {
                let inner = n.children().next().ok_or("internal: empty parentheses")?;
                self.expr(&inner, want)
            }
            K::LITERAL => self.literal(n, want),
            K::PHYSICAL_LITERAL => {
                let name = n.children().last().and_then(|u| last_ident(&u));
                let unit = match name.as_ref().and_then(|t| self.targets(t).first().copied()) {
                    Some(d) => self.unit(d)?,
                    None => match name.and_then(|t| unit_factor(&identifier_key(t.text()))) {
                        Some(unit) => unit,
                        None => return self.unsupported(n, "this physical unit"),
                    },
                };
                let number = child(n, K::LITERAL).map_or(Ok(1.0), |l| {
                    l.text().to_string().replace('_', "").trim().parse::<f64>()
                });
                match number {
                    Ok(x) => Ok((TIME, V::K((x * unit as f64).round() as i64))),
                    Err(_) => self.err(n, "malformed time literal"),
                }
            }
            K::NAME | K::SELECTED_NAME => {
                let ids = last_ident(n).map(|t| self.targets(&t)).unwrap_or_default();
                let Some(&first) = ids.first() else {
                    let p = self.place(n)?;
                    return Ok(self.load(&p));
                };
                // A literal of the expected type, when a subprogram has the name too
                // (`uniform` of math_real).
                let literal = |d: &&DeclId| {
                    let decl = self
                        .cx
                        .an
                        .decl(**d)
                        .filter(|x| x.kind == DeclKind::EnumLiteral);
                    let base = decl.and_then(|x| self.cx.an.base_type(x.subtype?));
                    base.is_some_and(|b| want == Some(&Ty::Enum(b, 0, 255)))
                };
                let first = ids.iter().find(literal).copied().unwrap_or(first);
                let decl = self.cx.decl(first)?;
                match decl.kind {
                    DeclKind::EnumLiteral => {
                        // An overloaded literal: the one of the expected type.
                        let bases = ids
                            .iter()
                            .filter_map(|d| self.cx.an.base_type(self.cx.an.decl(*d)?.subtype?));
                        let bases: Vec<DeclId> = bases.collect();
                        let wanted = bases
                            .iter()
                            .find(|b| want == Some(&Ty::Enum(**b, 0, 255)))
                            .or(bases.first());
                        let Some(&base) = wanted else {
                            return self.err(n, "enumeration literal of unknown type");
                        };
                        let pos = self.cx.literals(base)?.iter().position(|l| *l == decl.name);
                        Ok((
                            Ty::Enum(base, 0, 255),
                            V::K(pos.ok_or("internal: literal not in its type")? as i64),
                        ))
                    }
                    DeclKind::PhysicalUnit => Ok((TIME, V::K(self.unit(first)?))),
                    // A procedure of the same name may come first among the candidates.
                    DeclKind::Function | DeclKind::Alias | DeclKind::Procedure
                        if ids.iter().any(|d| {
                            self.cx
                                .an
                                .decl(*d)
                                .is_some_and(|d| d.kind == DeclKind::Function)
                        }) =>
                    {
                        self.call_fn(n, &ids, None, want)
                    }
                    _ => {
                        let p = self.place(n)?;
                        Ok(self.load(&p))
                    }
                }
            }
            K::CALL_EXPR => {
                let head = n.children().next().ok_or("internal: call without a name")?;
                if head.kind() == K::ATTRIBUTE_NAME {
                    if attr_name(&head) == "image" {
                        return self.text_value(n);
                    }
                    return self.attribute(&head, &args(n));
                }
                let named = matches!(head.kind(), K::NAME | K::SELECTED_NAME);
                let ids = last_ident(&head)
                    .filter(|_| named)
                    .map(|t| self.targets(&t))
                    .unwrap_or_default();
                let ids: Vec<DeclId> = ids.iter().flat_map(|d| self.aliased(*d)).collect();
                // `to_string(x)` of the packages as a value: built as a text.
                let name = self.fn_name(&head);
                if (text_radix(&name).is_some() || name == "justify")
                    && ids.iter().any(|d| self.cx.std_name(*d).is_some())
                    && !self.cx.texts_only
                    && !self.string_fn(n)
                {
                    return self.text_value(n);
                }
                if ids.iter().any(|d| {
                    self.cx
                        .an
                        .decl(*d)
                        .is_some_and(|d| d.kind == DeclKind::Function)
                }) {
                    return self.call_fn(n, &ids, Some(n), want);
                }
                match self.target(&head).filter(|_| named) {
                    Some((d, decl))
                        if matches!(
                            decl.kind,
                            DeclKind::Type
                                | DeclKind::IncompleteType
                                | DeclKind::Subtype
                                | DeclKind::GenericType
                        ) =>
                    {
                        let to = self.mark_at(&head, d)?;
                        let [arg] = args(n).try_into().map_err(|_| {
                            self.loc_text(n) + ": a type conversion takes one value"
                        })?;
                        let (from, v) = self.expr(&arg, None)?;
                        self.convert(n, to, &from, v, Some(&arg))
                    }
                    _ => {
                        let p = self.place(n)?;
                        Ok(self.load(&p))
                    }
                }
            }
            K::ATTRIBUTE_NAME => self.attribute(n, &[]),
            K::UNARY_EXPR | K::BINARY_EXPR => {
                let ids = tokens(n).next().map(|op| self.targets(&op));
                let view = self.view(&ids.unwrap_or_default());
                let outer = std::mem::replace(&mut self.cx.vec_as, view);
                let done = match n.kind() {
                    K::UNARY_EXPR => self.unary(n, want),
                    _ => self.binary(n, want),
                };
                self.cx.vec_as = outer;
                done
            }
            K::AGGREGATE => self.aggregate(n, want),
            K::QUALIFIED_EXPR => {
                let (Some(mark), Some(inner)) = (n.children().next(), n.children().last()) else {
                    return self.err(n, "malformed qualified expression");
                };
                let ty = self.prefix_ty(&mark)?;
                self.expr(&inner, Some(&ty))
            }
            K::ALLOCATOR => self.allocator(n, want),
            _ => self.unsupported(n, "this expression"),
        }
    }

    /// The type that an access type points to.
    fn designated(&mut self, access: DeclId) -> R<Ty> {
        let decl = self.cx.decl(access)?;
        let node = self.decl_node(decl, &[K::TYPE_DECL])?;
        let ind = node
            .descendants()
            .find(|c| c.kind() == K::SUBTYPE_INDICATION);
        let ind = ind.ok_or("internal: access type without a subtype")?;
        self.in_file(decl.file, |fx| fx.subtype(&ind))
    }

    /// `new t`, `new t(1 to n)` or `new t'(value)`: memory that lasts until `deallocate`.
    /// An array of a type without bounds is kept after its left bound and its length.
    fn allocator(&mut self, n: &SyntaxNode, want: Option<&Ty>) -> R<(Ty, V)> {
        let Some(Ty::Acc(access)) = want else {
            return self.err(n, "`new` where no access type is expected");
        };
        let to = self.designated(*access)?;
        let open = !to.constrained();
        // The parser wraps both `new t(1 to n)` and `new t'(value)` in a subtype indication.
        let ind = child(n, K::SUBTYPE_INDICATION).ok_or("internal: `new` without a type")?;
        let (ty, value) = match child(&ind, K::QUALIFIED_EXPR) {
            Some(q) => {
                let (ty, v) = self.expr(&q, Some(&to))?;
                (ty, Some(v))
            }
            None => {
                self.heap = true;
                let ty = self.subtype(&ind);
                self.heap = false;
                (ty?, None)
            }
        };
        if !ty.constrained() {
            return self.err(n, "`new` needs the bounds of the array");
        }
        let size = self.size_v(&ty);
        // Elements of any length too (`array (natural range <>) of integer_vector`): their
        // bounds follow those of the array.
        let inner = (to.arr()).is_some_and(|a| !a.elem.constrained() && a.elem.arr().is_some());
        let header = V::K(if !open {
            0
        } else if inner {
            32
        } else {
            16
        });
        let total = self.ibin(Op::Add, size, header);
        let block = self.call(rt::rt_new as *const () as usize, &[total]);
        let data = self.ibin(Op::Add, block, header);
        if let (true, Some(a)) = (open, ty.arr()) {
            // shortcut: an array reached through an access type counts up. One allocated
            // `downto` is kept from its low bound with its length negated: used as a whole
            // (copied, compared, printed, measured) it is right, and reading it by index
            // stops the simulation (`counted_up`). Make the direction of an array a value
            // of the simulation when a design indexes such an array.
            let (left, right, len) = self.bounds(a);
            let (low, len) = match a.down {
                true => (right, self.ibin(Op::Sub, V::K(0), len)),
                false => (left, len),
            };
            self.store(block, 0, &WORD, low);
            self.store(block, 8, &WORD, len);
            if let (true, Some(e)) = (inner, a.elem.arr()) {
                let (left, right, len) = self.bounds(e);
                let (low, len) = match e.down {
                    true => (right, self.ibin(Op::Sub, V::K(0), len)),
                    false => (left, len),
                };
                self.store(block, 16, &WORD, low);
                self.store(block, 24, &WORD, len);
            }
        }
        match value {
            Some(v) => self.store(data, 0, &ty, v),
            // The default value of each element; an array sized by the code stays zeroed,
            // which is the first literal of its elements.
            None if !ty.dynamic() => {
                let blank = self.cx.k.alloc(ty.size().max(1) as usize);
                // SAFETY: `blank` was just allocated with this length.
                ty.default_init(unsafe {
                    std::slice::from_raw_parts_mut(blank, ty.size() as usize)
                });
                self.copy(data, V::K(blank as i64), size);
            }
            None => {}
        }
        Ok((Ty::Acc(*access), block))
    }

    /// The elements of `a` are about to be reached by their index, or its direction read:
    /// what an access value points to must count up (see `allocator`).
    fn counted_up(&mut self, a: &Arr) {
        if let Some(flag) = self.cx.derefs.get(&a.dynamic).copied() {
            self.call(
                rt::rt_counted_up as *const () as usize,
                &[V::K(flag as i64), V::K(self.loc)],
            );
        }
    }

    /// The index `v` of an element of `a`, or one of its bounds, when `a` is what an access
    /// value points to: see `rt_mirror`.
    fn mirrored(&mut self, a: &Arr, v: V) -> V {
        match self.cx.derefs.get(&a.dynamic).copied() {
            Some(flag) => {
                let args = [V::K(flag as i64), V::K(a.dynamic as i64), v];
                self.call(rt::rt_mirror as *const () as usize, &args)
            }
            None => v,
        }
    }

    /// The object that the access value at `p` points to.
    fn deref(&mut self, n: &SyntaxNode, p: Place) -> R<Place> {
        let Ty::Acc(access) = p.ty else {
            return self.err(n, "this is not of an access type");
        };
        let (_, pointer) = self.load(&p);
        let block = self.call(
            rt::rt_deref as *const () as usize,
            &[pointer, V::K(self.loc)],
        );
        let to = self.designated(access)?;
        let (addr, ty) = match to.arr().filter(|_| !to.constrained()) {
            Some(a) => {
                let left = self.load_at(block, &WORD);
                let flag = self.cx.k.alloc(8) as usize;
                let len = self.call(
                    rt::rt_open_len as *const () as usize,
                    &[block, V::K(flag as i64)],
                );
                let mut like = a.clone();
                let mut header = 16;
                if let Some(e) = a.elem.arr().filter(|e| e.len == UNCONSTRAINED) {
                    // Its elements are of any length: their bounds come next.
                    let pair = self.ibin(Op::Add, block, V::K(16));
                    let eleft = self.load_at(pair, &WORD);
                    let eflag = self.cx.k.alloc(8) as usize;
                    let args = [pair, V::K(eflag as i64)];
                    let elen = self.call(rt::rt_open_len as *const () as usize, &args);
                    like.elem = self.sized(e, eleft, false, elen);
                    if let Some(bounds) = like.elem.arr().map(|a| a.dynamic) {
                        self.cx.derefs.insert(bounds, eflag);
                    }
                    header = 32;
                }
                let ty = self.sized(&like, left, false, len);
                if let Some(bounds) = ty.arr().map(|a| a.dynamic) {
                    self.cx.derefs.insert(bounds, flag);
                }
                (self.ibin(Op::Add, block, V::K(header)), ty)
            }
            None => (block, to),
        };
        Ok(Place {
            sig: None,
            addr,
            noff: V::K(0),
            konst: None,
            fixed: (0, ty.extent()),
            frozen: false,
            ty,
        })
    }

    fn literal(&mut self, n: &SyntaxNode, want: Option<&Ty>) -> R<(Ty, V)> {
        let Some(t) = tokens(n).next() else {
            return self.err(n, "empty literal");
        };
        let text = t.text().replace('_', "").to_ascii_lowercase();
        let int = |v: Option<i64>| match v {
            Some(v) => Ok((WIDE, V::K(v))),
            None => self.unsupported(
                n,
                "this numeric literal (real numbers are not supported yet)",
            ),
        };
        match t.kind() {
            // No object: the address 0, of the access type that is expected.
            K::NULL_KW => match want {
                Some(ty @ Ty::Acc(_)) => Ok((ty.clone(), V::K(0))),
                _ => self.err(n, "`null` where no access type is expected"),
            },
            K::DECIMAL_LITERAL if text.contains('.') => match text.parse::<f64>() {
                Ok(x) => Ok((REAL, V::K(x.to_bits() as i64))),
                Err(_) => self.err(n, "malformed number"),
            },
            K::DECIMAL_LITERAL => {
                let (mantissa, exp) = text.split_once('e').unwrap_or((&text, "0"));
                let exp = exp.trim_start_matches('+').parse::<u32>().ok();
                int(mantissa
                    .parse::<i64>()
                    .ok()
                    .zip(exp)
                    .and_then(|(m, e)| m.checked_mul(10i64.checked_pow(e)?)))
            }
            K::BASED_LITERAL => {
                // `16#f.f#e1`: base, digits, and an exponent that is a power of the base.
                // A colon may stand for the sharp sign.
                let mut it = text.split(['#', ':']);
                let base = it
                    .next()
                    .and_then(|b| b.parse::<u32>().ok())
                    .filter(|b| (2..=16).contains(b));
                let digits = it.next().unwrap_or("");
                let exp = it.next().map(|e| e.trim_start_matches('e'));
                let exp = exp
                    .filter(|e| !e.is_empty())
                    .map_or(Some(0), |e| e.parse::<i32>().ok());
                let (Some(base), Some(exp)) = (base, exp) else {
                    return self.err(n, "malformed number");
                };
                let Some((whole, part)) = digits.split_once('.') else {
                    let value = i64::from_str_radix(digits, base).ok();
                    let scale = u32::try_from(exp)
                        .ok()
                        .and_then(|e| (base as i64).checked_pow(e));
                    return int(value.zip(scale).and_then(|(v, s)| v.checked_mul(s)));
                };
                let mut value = 0.0;
                for (i, c) in whole.chars().chain(part.chars()).enumerate() {
                    let Some(digit) = c.to_digit(base) else {
                        return self.err(n, "malformed number");
                    };
                    let place = whole.len() as i32 - 1 - i as i32 + exp;
                    value += digit as f64 * (base as f64).powi(place);
                }
                Ok((REAL, V::K(value.to_bits() as i64)))
            }
            K::CHAR_LITERAL => {
                // Without a type from the context: a character.
                let d = match want.map(|w| w.arr().map_or(w, |a| &a.elem)) {
                    Some(Ty::Enum(d, ..)) => *d,
                    None => self.cx.character,
                    _ => return self.err(n, "cannot tell the type of this character literal"),
                };
                match self.cx.literals(d)?.iter().position(|l| l == t.text()) {
                    Some(pos) => Ok((Ty::Enum(d, 0, 255), V::K(pos as i64))),
                    None => self.err(
                        n,
                        &format!("{} is not a value of the expected type", t.text()),
                    ),
                }
            }
            K::STRING_LITERAL | K::BIT_STRING_LITERAL => {
                let chars: Vec<char> = if t.kind() == K::STRING_LITERAL {
                    let s = t.text();
                    // Between `"` or (an old replacement character) `%`.
                    let quote = &s[..1];
                    (s[1..s.len() - 1].replace(&quote.repeat(2), quote))
                        .chars()
                        .collect()
                } else {
                    match bit_string(&text.replace('%', "\"")) {
                        Some(bits) => bits,
                        None => return self.err(n, "malformed bit string literal"),
                    }
                };
                let string = Arr {
                    base: self.cx.string,
                    elem: Ty::Enum(self.cx.character, 0, 255),
                    left: 1,
                    down: false,
                    len: 0,
                    dynamic: 0,
                };
                // Next to a lone element, as in `"00" & bit`: an array of that element, of a type not known yet.
                let lone = match want {
                    Some(Ty::Enum(e, ..)) => Some(Arr {
                        base: *e,
                        elem: Ty::Enum(*e, 0, 255),
                        left: 0,
                        down: false,
                        len: 0,
                        dynamic: 0,
                    }),
                    _ => None,
                };
                // Without a context, `b"1100" and b"1010"` are of `bit_vector`.
                let bits = Arr {
                    base: self.cx.bit_vector,
                    elem: Ty::Enum(self.cx.bit, 0, 255),
                    left: 0,
                    ..string.clone()
                };
                let alone = if t.kind() == K::STRING_LITERAL {
                    &string
                } else {
                    &bits
                };
                let a = want
                    .and_then(|w| w.arr())
                    .or(lone.as_ref())
                    .unwrap_or(alone);
                let Ty::Enum(e, ..) = a.elem else {
                    return self.err(
                        n,
                        "a string literal for an array whose elements are not characters",
                    );
                };
                let lits = self.cx.literals(e)?;
                let mut bytes = Vec::with_capacity(chars.len());
                for c in &chars {
                    let Some(pos) = lits.iter().position(|l| *l == format!("'{c}'")) else {
                        return self.err(n, &format!("'{c}' is not a value of the element type"));
                    };
                    bytes.push(pos as u8);
                }
                let data = self.cx.k.alloc(bytes.len());
                // SAFETY: `data` was just allocated with at least this length.
                unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len()) };
                let len = bytes.len() as u32;
                let ty = if a.len == len {
                    a.with(a.left, a.down, len)
                } else {
                    // Without bounds of its own: from the left bound of the index subtype.
                    let open = a.len == UNCONSTRAINED && a.base != self.cx.string;
                    let left = if open {
                        a.left
                    } else {
                        (a.base == self.cx.string) as i64
                    };
                    a.with(left, false, len)
                };
                Ok((ty, V::K(data as i64)))
            }
            _ => self.unsupported(n, "this literal"),
        }
    }

    fn unary(&mut self, n: &SyntaxNode, want: Option<&Ty>) -> R<(Ty, V)> {
        let (Some(op), Some(operand)) = (tokens(n).next(), n.children().next()) else {
            return self.err(n, "malformed expression");
        };
        if let Some(result) = self.operator(n, &op, std::slice::from_ref(&operand))? {
            return Ok(result);
        }
        let (ty, v) = self.expr(&operand, want)?;
        let cls = self.cx.cls(&ty);
        let size = self.size_v(&ty);
        let bits = self.bits(&ty);
        let v = match (op.kind(), cls) {
            (K::PLUS, Cls::Int | Cls::Time | Cls::Real) => v,
            (K::MINUS, Cls::Real) => self.real(rt::R_SUB, V::K(0), v),
            (K::ABS_KW, Cls::Real) => self.real(rt::R_ABS, v, V::K(0)),
            (K::MINUS, Cls::Int | Cls::Time) => self.ibin(Op::Sub, V::K(0), v),
            (K::MINUS | K::ABS_KW, Cls::Sgn | Cls::BSgn) => {
                let out = self.temp_v(size);
                self.call(
                    rt::rt_num_bin as *const () as usize,
                    &[
                        V::K(if op.kind() == K::MINUS { 1 } else { 6 }),
                        out,
                        size,
                        V::K(0),
                        V::K(0),
                        V::K(2),
                        v,
                        size,
                        V::K(1 | self.of_bits(&ty)),
                    ],
                );
                out
            }
            (K::ABS_KW, Cls::Int | Cls::Time) => match v {
                V::K(k) => V::K(k.wrapping_abs()),
                V::S(s) => V::S(self.b.ins().iabs(s)),
            },
            (K::NOT_KW, Cls::Bool | Cls::Bit) => self.ibin(Op::Xor, v, V::K(1)),
            (K::NOT_KW, Cls::Logic) => {
                let at = self.ibin(Op::Add, V::K(rt::NOT.as_ptr() as i64), v);
                self.load_at(at, &ty)
            }
            (K::NOT_KW, Cls::LVec | Cls::Uns | Cls::Sgn) => {
                let out = self.temp_v(size);
                self.call(rt::rt_vec_not as *const () as usize, &[out, v, size]);
                out
            }
            (K::NOT_KW, _) if bits => {
                let out = self.temp_v(size);
                self.call(rt::rt_bits_not as *const () as usize, &[out, v, size]);
                out
            }
            // VHDL-2008: an operator before a vector of bits combines them.
            (K::AND_KW | K::OR_KW | K::XOR_KW | K::NAND_KW | K::NOR_KW | K::XNOR_KW, _) if bits => {
                let elem = ty.arr().ok_or("internal: not an array")?.elem.clone();
                let (table, start) = match op.kind() {
                    K::AND_KW | K::NAND_KW => (&rt::BIT_LOGIC[0], 1),
                    K::OR_KW | K::NOR_KW => (&rt::BIT_LOGIC[1], 0),
                    _ => (&rt::BIT_LOGIC[2], 0),
                };
                let args = [V::K(table.as_ptr() as i64), v, size, V::K(start)];
                let v = self.call(rt::rt_vec_reduce as *const () as usize, &args);
                let negate = matches!(op.kind(), K::NAND_KW | K::NOR_KW | K::XNOR_KW) as i64;
                return Ok((elem, self.ibin(Op::Xor, v, V::K(negate))));
            }
            (K::QQ, Cls::Logic) => return Ok((self.bool_ty(), self.is_one(v))),
            // VHDL-2008: an operator before a vector combines its elements.
            (
                K::AND_KW | K::OR_KW | K::XOR_KW | K::NAND_KW | K::NOR_KW | K::XNOR_KW,
                Cls::LVec | Cls::Uns | Cls::Sgn,
            ) => {
                let elem = ty.arr().ok_or("internal: not an array")?.elem.clone();
                let (table, start) = match op.kind() {
                    K::AND_KW | K::NAND_KW => (&rt::AND, 3),
                    K::OR_KW | K::NOR_KW => (&rt::OR, 2),
                    _ => (&rt::XOR, 2),
                };
                let args = [V::K(table.as_ptr() as i64), v, size, V::K(start)];
                let mut v = self.call(rt::rt_vec_reduce as *const () as usize, &args);
                if matches!(op.kind(), K::NAND_KW | K::NOR_KW | K::XNOR_KW) {
                    let at = self.ibin(Op::Add, V::K(rt::NOT.as_ptr() as i64), v);
                    v = self.load_at(at, &elem);
                }
                return Ok((elem, v));
            }
            _ => return self.unsupported(n, &format!("`{}` on this type", op.text())),
        };
        Ok((ty, v))
    }

    /// Whether a std_ulogic is '1' or 'H'.
    fn is_one(&mut self, v: V) -> V {
        let low = self.ibin(Op::And, v, V::K(!4));
        self.ibin(Op::Eq, low, V::K(3))
    }

    /// 4, the flag that tells the kernel's numeric functions that the elements are bits
    /// (numeric_bit), for a vector of bits; else 0.
    fn of_bits(&self, ty: &Ty) -> i64 {
        (ty.arr()).map_or(0, |a| 4 * (self.cx.cls(&a.elem) == Cls::Bit) as i64)
    }

    /// A number written into a vector that numeric_std or numeric_bit reads.
    fn number_into(&mut self, a: &Arr, out: V, len: V, v: V) {
        self.call(rt::rt_num_from_int as *const () as usize, &[out, len, v]);
        if self.cx.cls(&a.elem) == Cls::Bit {
            self.call(rt::rt_num_bits as *const () as usize, &[out, len]);
        }
    }

    /// A numeric_std operand for the kernel: value or address, length, kind.
    fn num_operand(&mut self, n: &SyntaxNode, ty: &Ty, v: V) -> R<[V; 3]> {
        match self.cx.cls(ty) {
            Cls::Int => Ok([v, V::K(0), V::K(2)]),
            Cls::Uns | Cls::BUns => Ok([v, self.size_v(ty), V::K(self.of_bits(ty))]),
            Cls::Sgn | Cls::BSgn => Ok([v, self.size_v(ty), V::K(1 | self.of_bits(ty))]),
            // `count + carry`: a std_ulogic or a bit is a number of one bit.
            c @ (Cls::Logic | Cls::Bit) => {
                let bit = self.temp(1);
                self.store(bit, 0, ty, v);
                Ok([bit, V::K(1), V::K(if c == Cls::Bit { 4 } else { 0 })])
            }
            _ => self.unsupported(n, "this operator on these types"),
        }
    }

    /// How an operator or function of one of these declarations reads a
    /// `std_logic_vector` (the flag says `bit_vector`): as a number without a sign in `numeric_std_unsigned` and
    /// `std_logic_unsigned`, with one in `std_logic_signed`.
    fn view(&self, ids: &[DeclId]) -> Option<(bool, Cls)> {
        ids.iter().find_map(|d| {
            let unit = self.cx.an.units().get(d.unit as usize)?;
            match (unit.library.as_str(), unit.name.as_str()) {
                ("ieee", "numeric_std_unsigned" | "std_logic_unsigned") => Some((false, Cls::Uns)),
                ("ieee", "std_logic_signed") => Some((false, Cls::Sgn)),
                // The same for a `bit_vector`.
                ("ieee", "numeric_bit_unsigned") => Some((true, Cls::BUns)),
                _ => None,
            }
        })
    }

    /// An operator that the design declares, `function "+" (a, b : t) return t`, if the
    /// operator `op` names one that accepts these operands.
    fn operator(
        &mut self,
        n: &SyntaxNode,
        op: &SyntaxToken,
        operands: &[SyntaxNode],
    ) -> R<Option<(Ty, V)>> {
        let user: Vec<DeclId> = (self.targets(op).into_iter())
            .filter(|d| self.cx.std_name(*d).is_none())
            .filter(|d| (self.cx.an.decl(*d)).is_some_and(|x| x.kind == DeclKind::Function))
            .collect();
        if user.is_empty() {
            return Ok(None);
        }
        match self.overload_of(n, &user, operands, true, false) {
            Ok(Some(candidate)) => self.expand(n, candidate),
            _ => Ok(None),
        }
    }

    fn binary(&mut self, n: &SyntaxNode, want: Option<&Ty>) -> R<(Ty, V)> {
        let mut operands = n.children();
        let (Some(ln), Some(rn), Some(op)) = (operands.next(), operands.next(), tokens(n).next())
        else {
            return self.err(n, "malformed expression");
        };
        if let Some(result) = self.operator(n, &op, &[ln.clone(), rn.clone()])? {
            return Ok(result);
        }
        let opk = op.kind();
        let relational = matches!(opk, K::EQ | K::NEQ | K::LT | K::LTE | K::GT | K::GTE);
        // An operand of `&` is of the type the context wants, not of its length.
        let part = (want.and_then(|w| w.arr()))
            .filter(|a| opk == K::AMP && a.dynamic == 0 && ln.kind() == K::AGGREGATE)
            .map(|a| a.with(a.left, a.down, UNCONSTRAINED));
        let want = part.as_ref().or(want);
        let hint = if relational { None } else { want };
        // A literal or aggregate takes its type from the other operand.
        let (lt, lv, rt_, rv);
        if needs_ctx(&ln) && !needs_ctx(&rn) {
            (rt_, rv) = self.expr(&rn, hint)?;
            // In `"00" & bit` and `x"00" + 1`, the literal is of the array type the context
            // wants.
            let text = matches!(ln.kind(), K::LITERAL) && ln.text().to_string().ends_with('"');
            let lhint = if (opk == K::AMP || text) && !rt_.composite() {
                hint.or(Some(&rt_))
            } else {
                Some(&rt_)
            };
            (lt, lv) = self.expr(&ln, lhint)?;
        } else {
            (lt, lv) = self.expr(&ln, hint)?;
            let lc = self.cx.cls(&lt);
            if lc == Cls::Bool && matches!(opk, K::AND_KW | K::OR_KW | K::NAND_KW | K::NOR_KW) {
                // `and` and `or` of booleans do not evaluate the right operand when the left decides.
                let decides = matches!(opk, K::OR_KW | K::NOR_KW) as i64;
                let negate = matches!(opk, K::NAND_KW | K::NOR_KW) as i64;
                if let V::K(k) = lv {
                    // Known now: the result, or the right operand alone.
                    if k == decides {
                        return Ok((lt, V::K(k ^ negate)));
                    }
                    let (rt_, rv) = self.expr(&rn, Some(&lt))?;
                    if self.cx.cls(&rt_) != Cls::Bool {
                        return self.err(&rn, "expected a boolean");
                    }
                    return Ok((lt, self.ibin(Op::Xor, rv, V::K(negate))));
                }
                let slot = self.temp(8);
                self.store(slot, 0, &WORD, lv);
                let (right, done) = (self.b.create_block(), self.b.create_block());
                let decided = self.ibin(Op::Eq, lv, V::K(decides));
                self.branch(decided, done, right);
                self.b.switch_to_block(right);
                let (rt_, rv) = self.expr(&rn, Some(&lt))?;
                if self.cx.cls(&rt_) != Cls::Bool {
                    return self.err(&rn, "expected a boolean");
                }
                self.store(slot, 0, &WORD, rv);
                self.jump_to_new(done);
                let v = self.load_at(slot, &WORD);
                return Ok((lt, self.ibin(Op::Xor, v, V::K(negate))));
            }
            // In `text & (1 to n => ' ')`, the aggregate has the bounds of its choices.
            let open = lt
                .arr()
                .filter(|_| opk == K::AMP && rn.kind() == K::AGGREGATE);
            let open = open.map(|a| {
                Ty::Arr(Rc::new(Arr {
                    len: UNCONSTRAINED,
                    dynamic: 0,
                    ..a.clone()
                }))
            });
            let rhint = if opk == K::AMP && !lt.composite() && needs_ctx(&rn) {
                hint.or(Some(&lt))
            } else {
                open.as_ref().or(Some(&lt))
            };
            (rt_, rv) = self.expr(&rn, rhint)?;
        }
        let (lc, rc) = (self.cx.cls(&lt), self.cx.cls(&rt_));
        let numeric = |c: Cls| matches!(c, Cls::Uns | Cls::Sgn | Cls::BUns | Cls::BSgn);
        let carry = |c: Cls| c == Cls::Logic && matches!(opk, K::PLUS | K::MINUS);
        let is_num = (numeric(lc) && (numeric(rc) || rc == Cls::Int || carry(rc)))
            || ((lc == Cls::Int || carry(lc)) && numeric(rc));
        let scalar = !lt.composite() && !rt_.composite();
        let (ls, rs) = (lt.extent(), rt_.extent());
        let dynamic = lt.dynamic() || rt_.dynamic();
        if matches!(
            opk,
            K::SLL_KW | K::SRL_KW | K::SLA_KW | K::SRA_KW | K::ROL_KW | K::ROR_KW
        ) {
            return self.shift(n, opk, (lt, lv), (rt_, rv));
        }
        if matches!(opk, K::QEQ | K::QNEQ | K::QLT | K::QLTE | K::QGT | K::QGTE) {
            return self.matching(n, opk, (lt, lv), (rt_, rv));
        }
        let op = match opk {
            K::PLUS => Op::Add,
            K::MINUS => Op::Sub,
            K::STAR => Op::Mul,
            K::SLASH => Op::Div,
            K::REM_KW => Op::Rem,
            K::MOD_KW => Op::Mod,
            K::AND_KW | K::NAND_KW => Op::And,
            K::OR_KW | K::NOR_KW => Op::Or,
            K::XOR_KW | K::XNOR_KW => Op::Xor,
            K::EQ => Op::Eq,
            K::NEQ => Op::Ne,
            K::LT => Op::Lt,
            K::LTE => Op::Le,
            K::GT => Op::Gt,
            K::GTE => Op::Ge,
            K::AMP => return self.concat(n, want, (lt, lv), (rt_, rv)),
            K::STAR2 if lc == Cls::Real && matches!(rc, Cls::Int | Cls::Real) => {
                let code = if rc == Cls::Int {
                    rt::R_POWI
                } else {
                    rt::R_POW
                };
                return Ok((lt, self.real(code, lv, rv)));
            }
            K::STAR2 if lc == Cls::Int && rc == Cls::Int => {
                return Ok((
                    lt,
                    match (lv, rv) {
                        (V::K(a), V::K(b)) => V::K(rt::rt_pow(a, b)),
                        _ => self.call(rt::rt_pow as *const () as usize, &[lv, rv]),
                    },
                ));
            }
            _ => return self.unsupported(n, &format!("the operator `{}`", op.text())),
        };
        if relational {
            let v = if lc == Cls::Real && rc == Cls::Real {
                let (a, b) = if matches!(op, Op::Gt | Op::Ge) {
                    (rv, lv)
                } else {
                    (lv, rv)
                };
                let code = match op {
                    Op::Eq | Op::Ne => rt::R_EQ,
                    Op::Lt | Op::Gt => rt::R_LT,
                    _ => rt::R_LE,
                };
                let v = self.real(code, a, b);
                self.ibin(Op::Xor, v, V::K((op == Op::Ne) as i64))
            } else if is_num {
                let (a, b) = (
                    self.num_operand(n, &lt, lv)?,
                    self.num_operand(n, &rt_, rv)?,
                );
                let code = [Op::Eq, Op::Ne, Op::Lt, Op::Le, Op::Gt, Op::Ge]
                    .iter()
                    .position(|o| *o == op)
                    .unwrap();
                self.call(
                    rt::rt_num_cmp as *const () as usize,
                    &[V::K(code as i64), a[0], a[1], a[2], b[0], b[1], b[2]],
                )
            } else if scalar && lc == rc {
                self.ibin(op, lv, rv)
            } else if !scalar
                && matches!(op, Op::Eq | Op::Ne)
                && (lt == rt_
                    || lt
                        .arr()
                        .zip(rt_.arr())
                        .is_some_and(|(a, b)| a.elem == b.elem))
            {
                let eq = if dynamic {
                    let (a, b) = (self.size_v(&lt), self.size_v(&rt_));
                    self.call(rt::rt_arr_eq as *const () as usize, &[lv, a, rv, b])
                } else if ls == rs {
                    self.call(
                        rt::rt_mem_eq as *const () as usize,
                        &[lv, rv, V::K(ls as i64)],
                    )
                } else {
                    V::K(0)
                };
                self.ibin(Op::Xor, eq, V::K((op == Op::Ne) as i64))
            } else if lt.arr().zip(rt_.arr()).is_some_and(|(a, b)| {
                a.elem == b.elem && matches!(a.elem, Ty::Enum(..) | Ty::Int(..) | Ty::Time(..))
            }) {
                // Arrays of enumeration values or integers: by element from the left.
                let wide = lt.arr().is_some_and(|a| !matches!(a.elem, Ty::Enum(..)));
                let code = [Op::Lt, Op::Le, Op::Gt, Op::Ge]
                    .iter()
                    .position(|o| *o == op)
                    .unwrap() as i64
                    + 10 * wide as i64;
                let (a, b) = (self.size_v(&lt), self.size_v(&rt_));
                self.call(
                    rt::rt_arr_cmp as *const () as usize,
                    &[V::K(code + 2), lv, a, rv, b],
                )
            } else {
                return self.unsupported(n, &format!("`{}` on these types", n.text()));
            };
            return Ok((self.bool_ty(), v));
        }
        let arith = matches!(
            op,
            Op::Add | Op::Sub | Op::Mul | Op::Div | Op::Rem | Op::Mod
        );
        let division = matches!(op, Op::Div | Op::Rem | Op::Mod);
        if division && matches!(rv, V::K(0)) && rc == Cls::Int {
            return self.err(n, "division by zero");
        }
        match (lc, rc) {
            (Cls::Real, Cls::Real) if matches!(op, Op::Add | Op::Sub | Op::Mul | Op::Div) => {
                let code = [Op::Add, Op::Sub, Op::Mul, Op::Div]
                    .iter()
                    .position(|o| *o == op)
                    .unwrap() as i64;
                Ok((lt, self.real(code, lv, rv)))
            }
            // `mod` of `ieee.math_real`.
            (Cls::Real, Cls::Real) if op == Op::Mod => {
                let code = rt::R_MATH + rt::MATH.iter().position(|f| *f == "fmod").unwrap() as i64;
                Ok((lt, self.real(code, lv, rv)))
            }
            (Cls::Time, Cls::Real) if matches!(op, Op::Mul | Op::Div) => {
                // Computed as a real number of femtoseconds, then rounded.
                let t = self.real(rt::R_FROM_INT, lv, V::K(0));
                let x = self.real(if op == Op::Mul { rt::R_MUL } else { rt::R_DIV }, t, rv);
                Ok((lt, self.real(rt::R_TO_INT, x, V::K(0))))
            }
            (Cls::Real, Cls::Time) if op == Op::Mul => {
                let t = self.real(rt::R_FROM_INT, rv, V::K(0));
                let x = self.real(rt::R_MUL, lv, t);
                Ok((rt_, self.real(rt::R_TO_INT, x, V::K(0))))
            }
            (Cls::Int, Cls::Int) if arith => Ok((lt, self.ibin(op, lv, rv))),
            (Cls::Time, Cls::Time) if matches!(op, Op::Add | Op::Sub | Op::Mod | Op::Rem) => {
                Ok((lt, self.ibin(op, lv, rv)))
            }
            (Cls::Time, Cls::Int) if matches!(op, Op::Mul | Op::Div) => {
                Ok((lt, self.ibin(op, lv, rv)))
            }
            (Cls::Int, Cls::Time) if op == Op::Mul => Ok((rt_, self.ibin(op, lv, rv))),
            (Cls::Time, Cls::Time) if op == Op::Div => Ok((WIDE, self.ibin(op, lv, rv))),
            _ if is_num && arith => {
                // The result lengths of numeric_std; an integer operand has none of its own.
                let la = if numeric(lc) {
                    self.size_v(&lt)
                } else {
                    V::K(0)
                };
                let ra = if numeric(rc) {
                    self.size_v(&rt_)
                } else {
                    V::K(0)
                };
                let len = match (op, numeric(lc), numeric(rc)) {
                    (Op::Add | Op::Sub, _, _) => match (la, ra) {
                        (V::K(a), V::K(b)) => V::K(a.max(b)),
                        _ => self.call(rt::rt_max as *const () as usize, &[la, ra]),
                    },
                    (Op::Mul, true, true) => self.ibin(Op::Add, la, ra),
                    (Op::Mul, true, false) => self.ibin(Op::Mul, la, V::K(2)),
                    (Op::Mul, false, _) => self.ibin(Op::Mul, ra, V::K(2)),
                    (Op::Rem | Op::Mod, true, true) => ra,
                    (_, true, _) => la,
                    _ => ra,
                };
                let vec = if numeric(lc) { &lt } else { &rt_ };
                let left = self.ibin(Op::Sub, len, V::K(1));
                let ty = self.sized(&vec.arr().unwrap().clone(), left, true, len);
                let (a, b) = (
                    self.num_operand(n, &lt, lv)?,
                    self.num_operand(n, &rt_, rv)?,
                );
                let code = [Op::Add, Op::Sub, Op::Mul, Op::Div, Op::Rem, Op::Mod]
                    .iter()
                    .position(|o| *o == op)
                    .unwrap();
                let out = self.temp_v(len);
                self.call(
                    rt::rt_num_bin as *const () as usize,
                    &[
                        V::K(code as i64),
                        out,
                        len,
                        a[0],
                        a[1],
                        a[2],
                        b[0],
                        b[1],
                        b[2],
                    ],
                );
                Ok((ty, out))
            }
            (Cls::Bool | Cls::Bit, _) if lc == rc && !arith => {
                let v = self.ibin(op, lv, rv);
                let negate = matches!(opk, K::NAND_KW | K::NOR_KW | K::XNOR_KW) as i64;
                Ok((lt, self.ibin(Op::Xor, v, V::K(negate))))
            }
            (Cls::Logic | Cls::LVec | Cls::Uns | Cls::Sgn, _) if lc == rc && !arith => {
                let table = match opk {
                    K::AND_KW => &rt::AND,
                    K::NAND_KW => &rt::NAND,
                    K::OR_KW => &rt::OR,
                    K::NOR_KW => &rt::NOR,
                    K::XOR_KW => &rt::XOR,
                    _ => &rt::XNOR,
                };
                let table = V::K(table.as_ptr() as i64);
                if lc == Cls::Logic {
                    let row = self.ibin(Op::Mul, lv, V::K(9));
                    let at = self.ibin(Op::Add, row, rv);
                    let at = self.ibin(Op::Add, table, at);
                    return Ok((lt.clone(), self.load_at(at, &lt)));
                }
                if !dynamic && ls != rs {
                    return self.err(n, "operands of different lengths");
                }
                self.same_size(n, &lt, &rt_)?;
                let size = self.size_v(&lt);
                let out = self.temp_v(size);
                self.call(
                    rt::rt_vec_logic as *const () as usize,
                    &[table, out, lv, rv, size],
                );
                Ok((lt, out))
            }
            _ if !arith => {
                // Vectors of `bit` or `boolean`, and (VHDL-2008) a vector with one element.
                let elem = |t: &Ty| t.arr().map(|a| a.elem.clone());
                let (vec, v, one) = match (elem(&lt), elem(&rt_)) {
                    (Some(e), None) if e == rt_ => (&lt, lv, Some(rv)),
                    (None, Some(e)) if e == lt => (&rt_, rv, Some(lv)),
                    (Some(a), Some(b)) if a == b => (&lt, lv, None),
                    _ => return self.unsupported(n, &format!("`{}` on these types", n.text())),
                };
                let index = [
                    K::AND_KW,
                    K::OR_KW,
                    K::XOR_KW,
                    K::NAND_KW,
                    K::NOR_KW,
                    K::XNOR_KW,
                ]
                .iter()
                .position(|k| *k == opk)
                .ok_or("internal: not a logical operator")?;
                let table = if self.bits(vec) {
                    &rt::BIT_LOGIC[index]
                } else if matches!(self.cx.cls(vec), Cls::LVec | Cls::Uns | Cls::Sgn) {
                    [&rt::AND, &rt::OR, &rt::XOR, &rt::NAND, &rt::NOR, &rt::XNOR][index]
                } else {
                    return self.unsupported(n, &format!("`{}` on these types", n.text()));
                };
                let table = V::K(table.as_ptr() as i64);
                let size = self.size_v(vec);
                let out = self.temp_v(size);
                match one {
                    Some(one) => self.call(
                        rt::rt_vec_logic_one as *const () as usize,
                        &[table, out, v, one, size],
                    ),
                    None => {
                        self.same_size(n, &lt, &rt_)?;
                        self.call(
                            rt::rt_vec_logic as *const () as usize,
                            &[table, out, lv, rv, size],
                        )
                    }
                };
                Ok((vec.clone(), out))
            }
            _ => self.unsupported(n, &format!("`{}` on these types", n.text())),
        }
    }

    /// Whether `ty` is a vector of `bit` or of `boolean`.
    fn bits(&self, ty: &Ty) -> bool {
        ty.arr()
            .is_some_and(|a| matches!(self.cx.cls(&a.elem), Cls::Bit | Cls::Bool))
    }

    /// `sll`, `srl`, `sla`, `sra`, `rol`, `ror`: on vectors of bits, of std_ulogic, and on
    /// the numbers of numeric_std.
    fn shift(&mut self, n: &SyntaxNode, opk: K, l: (Ty, V), r: (Ty, V)) -> R<(Ty, V)> {
        let (zero, mode) = match self.cx.cls(&l.0) {
            Cls::Uns => (2, 1),
            Cls::Sgn => (2, 2),
            Cls::BUns => (0, 1),
            Cls::BSgn => (0, 2),
            Cls::LVec => (2, 0),
            _ if self.bits(&l.0) => (0, 0),
            _ => return self.unsupported(n, &format!("`{}` on these types", n.text())),
        };
        if self.cx.cls(&r.0) != Cls::Int {
            return self.err(n, "a shift takes an integer count");
        }
        let op = [
            K::SLL_KW,
            K::SRL_KW,
            K::SLA_KW,
            K::SRA_KW,
            K::ROL_KW,
            K::ROR_KW,
        ]
        .iter()
        .position(|k| *k == opk)
        .ok_or("internal: not a shift")?;
        let size = self.size_v(&l.0);
        let out = self.temp_v(size);
        self.call(
            rt::rt_arr_shift as *const () as usize,
            &[V::K(op as i64), out, l.1, size, r.1, V::K(zero), V::K(mode)],
        );
        Ok((l.0, out))
    }

    /// The matching operators of VHDL-2008 (`?=`, `?<`, ...): their result is a bit or a
    /// std_ulogic, and '-' matches anything.
    fn matching(&mut self, n: &SyntaxNode, opk: K, l: (Ty, V), r: (Ty, V)) -> R<(Ty, V)> {
        let ((lt, lv), (rt_, rv)) = (l, r);
        let (lc, rc) = (self.cx.cls(&lt), self.cx.cls(&rt_));
        let code = [K::QEQ, K::QNEQ, K::QLT, K::QLTE, K::QGT, K::QGTE]
            .iter()
            .position(|k| *k == opk)
            .ok_or("internal: not a matching operator")? as i64;
        let numeric = |c: Cls| matches!(c, Cls::Uns | Cls::Sgn | Cls::BUns | Cls::BSgn);
        if (numeric(lc) && (numeric(rc) || rc == Cls::Int)) || (lc == Cls::Int && numeric(rc)) {
            let vec = if numeric(lc) { &lt } else { &rt_ };
            let elem = vec.arr().ok_or("internal: not an array")?.elem.clone();
            let (a, b) = (
                self.num_operand(n, &lt, lv)?,
                self.num_operand(n, &rt_, rv)?,
            );
            let v = self.call(
                rt::rt_num_match as *const () as usize,
                &[V::K(code), a[0], a[1], a[2], b[0], b[1], b[2]],
            );
            return Ok((elem, v));
        }
        let op = [Op::Eq, Op::Ne, Op::Lt, Op::Le, Op::Gt, Op::Ge][code as usize];
        match (lc, rc) {
            (Cls::Bit | Cls::Bool, _) if lc == rc => Ok((lt, self.ibin(op, lv, rv))),
            (Cls::Logic, Cls::Logic) if code >= 2 => {
                let v = self.call(
                    rt::rt_logic_order as *const () as usize,
                    &[V::K(code), lv, rv],
                );
                Ok((lt, v))
            }
            (Cls::Logic, Cls::Logic) | (Cls::LVec, Cls::LVec) if code < 2 => {
                self.same_size(n, &lt, &rt_)?;
                let size = self.size_v(&lt);
                let (a, b) = (self.addr_of(&lt, lv), self.addr_of(&rt_, rv));
                let v = self.call(
                    rt::rt_match as *const () as usize,
                    &[a, b, size, V::K(code)],
                );
                let elem = lt.arr().map_or(lt.clone(), |a| a.elem.clone());
                Ok((elem, v))
            }
            _ if code < 2
                && self.bits(&lt)
                && lt.arr().map(|a| &a.elem) == rt_.arr().map(|a| &a.elem) =>
            {
                let (a, b) = (self.size_v(&lt), self.size_v(&rt_));
                let eq = self.call(rt::rt_arr_eq as *const () as usize, &[lv, a, rv, b]);
                let elem = lt.arr().ok_or("internal: not an array")?.elem.clone();
                Ok((elem, self.ibin(Op::Xor, eq, V::K(code))))
            }
            _ => self.unsupported(n, &format!("`{}` on these types", n.text())),
        }
    }

    fn concat(&mut self, n: &SyntaxNode, want: Option<&Ty>, l: (Ty, V), r: (Ty, V)) -> R<(Ty, V)> {
        // The array type: an operand's, unless both are elements.
        let arrays: Vec<&Arr> = [&l.0, &r.0].into_iter().filter_map(|t| t.arr()).collect();
        // A literal typed from a lone element (its base is the element type) yields to a real array type.
        let known = arrays
            .iter()
            .find(|a| Ty::Enum(a.base, 0, 255) != a.elem)
            .or(arrays.first());
        // Two characters and nothing else to go by make a string.
        let character = Ty::Enum(self.cx.character, 0, 255);
        let string = Arr {
            base: self.cx.string,
            elem: character.clone(),
            left: 1,
            down: false,
            len: UNCONSTRAINED,
            dynamic: 0,
        };
        let string = (l.0 == character && r.0 == character).then_some(&string);
        // Two bits likewise make a `bit_vector`.
        // shortcut: the two standard element types; look for the one array type in
        // scope of these elements when a design concatenates two of its own this way.
        let bits = Arr {
            base: self.cx.bit_vector,
            elem: l.0.clone(),
            left: 0,
            down: false,
            len: UNCONSTRAINED,
            dynamic: 0,
        };
        let bit = Ty::Enum(self.cx.bit, 0, 1);
        let string = string.or((l.0 == bit && r.0 == bit).then_some(&bits));
        let Some(a) = known.copied().or(want.and_then(|w| w.arr())).or(string) else {
            return self.err(n, "cannot tell the type of this concatenation");
        };
        // Integers of any subtype are elements of an array of integers.
        let same = |t: &Ty| *t == a.elem || matches!((t, &a.elem), (Ty::Int(..), Ty::Int(..)));
        let fits = |t: &Ty| t.arr().map_or(same(t), |o| same(&o.elem));
        if !fits(&l.0) || !fits(&r.0) {
            return self.err(n, "concatenation of different types");
        }
        let esize = a.elem.size().max(1);
        // The result starts at the left of the index subtype.
        // shortcut: 1 for strings and 0 for the rest; read the index subtype of the array type
        // when a design concatenates arrays of its own indexed from another value.
        let first = (a.base == self.cx.string) as i64;
        if l.0.dynamic() || r.0.dynamic() {
            let (ls, rs) = (self.size_v(&l.0), self.size_v(&r.0));
            let total = self.ibin(Op::Add, ls, rs);
            let out = self.temp_v(total);
            self.store(out, 0, &l.0, l.1);
            let second = self.ibin(Op::Add, out, ls);
            self.store(second, 0, &r.0, r.1);
            let len = self.ibin(Op::Div, total, V::K(esize as i64));
            return Ok((self.sized(a, V::K(first), false, len), out));
        }
        let total = l.0.size() + r.0.size();
        let ty = a.with(first, false, total / esize);
        let out = self.temp(total);
        self.store(out, 0, &l.0, l.1);
        self.store(out, l.0.size() as i64, &r.0, r.1);
        Ok((ty, out))
    }

    fn aggregate(&mut self, n: &SyntaxNode, want: Option<&Ty>) -> R<(Ty, V)> {
        // A record with elements of any length: each is as long as the value given for it.
        let sized;
        let mut want = want;
        if let Some(Ty::Rec(r)) = want.filter(|w| !w.constrained()) {
            let mut fields = r.fields.clone();
            let assocs = (n.children()).filter(|c| c.kind() == K::ELEMENT_ASSOCIATION);
            for (pos, assoc) in assocs.enumerate() {
                let Some(value) = assoc.children().last() else {
                    continue;
                };
                let named = |c: SyntaxNode| {
                    let key = identifier_key(&c.text().to_string());
                    r.fields.iter().position(|f| f.0 == *key)
                };
                let at: Vec<usize> = match child(&assoc, K::CHOICES) {
                    None => vec![pos],
                    Some(c) if has(&c, K::OTHERS_KW) => vec![],
                    Some(c) => c.children().filter_map(named).collect(),
                };
                for i in at {
                    if let Some(f) = fields.get_mut(i).filter(|f| !f.2.constrained()) {
                        f.2 = self.type_of(&value, Some(&f.2.clone()))?;
                    }
                }
            }
            let mut off = 0;
            for f in fields.iter_mut().filter(|f| f.2.constrained()) {
                f.1 = off;
                off += f.2.size();
            }
            sized = Ty::Rec(Rc::new(Rec {
                base: r.base,
                fields,
            }));
            want = Some(&sized);
        }
        if let Some(Ty::Rec(r)) = want {
            let out = self.temp(want.unwrap().size());
            let mut done = vec![false; r.fields.len()];
            let set = |fx: &mut Self, i: usize, value: &SyntaxNode| {
                let (_, off, fty) = &r.fields[i];
                let (t, v) = fx.expr(value, Some(fty))?;
                if t.size() != fty.size() || t.composite() != fty.composite() {
                    return fx.err(value, "the value does not fit the record element");
                }
                fx.store(out, *off as i64, fty, v);
                Ok(())
            };
            for (pos, assoc) in n
                .children()
                .filter(|c| c.kind() == K::ELEMENT_ASSOCIATION)
                .enumerate()
            {
                let Some(value) = assoc.children().last() else {
                    continue;
                };
                match child(&assoc, K::CHOICES) {
                    None if pos < r.fields.len() => {
                        set(self, pos, &value)?;
                        done[pos] = true;
                    }
                    None => return self.err(&assoc, "too many elements for the record"),
                    Some(c) if has(&c, K::OTHERS_KW) => {
                        for (i, was) in done.iter_mut().enumerate() {
                            if !std::mem::replace(was, true) {
                                set(self, i, &value)?;
                            }
                        }
                    }
                    Some(c) => {
                        for choice in c.children() {
                            let key = identifier_key(&choice.text().to_string());
                            let Some(i) = r.fields.iter().position(|f| f.0 == *key) else {
                                return self.err(&choice, "no such element in the record");
                            };
                            set(self, i, &value)?;
                            done[i] = true;
                        }
                    }
                }
            }
            if done.contains(&false) {
                return self.err(n, "the aggregate does not give every element of the record");
            }
            return Ok((want.unwrap().clone(), out));
        }
        // `string'(1 => c)` or `t'(a, b)`: the bounds come from the aggregate itself.
        let open;
        if let Some(a) = want
            .and_then(|w| w.arr())
            .filter(|a| a.len == UNCONSTRAINED)
        {
            // `(0 to n - 1 => x)` with bounds that the code computes: `x` that many times.
            let lone: Vec<SyntaxNode> = n.children().collect();
            if let [one] = lone.as_slice()
                && let Some(choices) = child(one, K::CHOICES)
                && let (Some(range), 1) = (choices.children().next(), choices.children().count())
                && range.kind() == K::RANGE_EXPR
                && self.krange(&range).is_err()
                && let Some(value) = one.children().last()
            {
                let (l, down, r) = self.range(&range)?;
                let span = match down {
                    true => self.ibin(Op::Sub, l, r),
                    false => self.ibin(Op::Sub, r, l),
                };
                let len = self.ibin(Op::Add, span, V::K(1));
                let (ety, v) = self.expr(&value, Some(&a.elem))?;
                let like = Arr {
                    elem: ety.clone(),
                    ..Arr::clone(a)
                };
                let ty = self.sized(&like, l, down, len);
                let (bytes, each) = (self.size_v(&ty), self.size_v(&ety));
                let out = self.temp_v(bytes);
                let one = self.addr_of(&ety, v);
                let args = [out, one, each, bytes];
                self.call(rt::rt_repeat as *const () as usize, &args);
                return Ok((ty, out));
            }
            let (mut low, mut high, mut count) = (i64::MAX, i64::MIN, 0);
            for assoc in n.children().filter(|c| c.kind() == K::ELEMENT_ASSOCIATION) {
                match child(&assoc, K::CHOICES) {
                    None => count += 1,
                    Some(c) if has(&c, K::OTHERS_KW) => {
                        return self.err(n, "`others` in an aggregate of unknown bounds");
                    }
                    Some(c) => {
                        for choice in c.children() {
                            let ranged = tokens(&choice)
                                .last()
                                .is_some_and(|t| t.text().to_ascii_lowercase().ends_with("range"));
                            let (l, down, len) = match choice.kind() {
                                K::RANGE_EXPR => self.krange(&choice)?,
                                // `(x'range => '0')`: as long as `x`.
                                K::ATTRIBUTE_NAME if ranged => self.krange(&choice)?,
                                _ => (self.kindex(&choice, a)?, false, 1),
                            };
                            let r = if down {
                                l - len as i64 + 1
                            } else {
                                l + len as i64 - 1
                            };
                            (low, high) = (low.min(l.min(r)), high.max(l.max(r)));
                        }
                    }
                }
            }
            // Positional elements start at the left bound of the index subtype; named ones
            // count up from the lowest choice.
            let (left, len) = match count {
                0 => (low, high - low + 1),
                _ if a.base == self.cx.string => (1, count),
                _ => (a.left, count),
            };
            open = Ty::Arr(Rc::new(Arr {
                left,
                down: false,
                len: len as u32,
                ..a.clone()
            }));
            want = Some(&open);
        }
        // Elements of any length (`slv_vector`): as long as the first one given.
        let sized;
        if let Some(a) = want.and_then(|w| w.arr())
            && !a.elem.constrained()
            && let Some(first) = n.children().find_map(|c| c.children().last())
        {
            let elem = self.type_of(&first, Some(&a.elem))?;
            sized = Ty::Arr(Rc::new(Arr {
                elem,
                ..Arr::clone(a)
            }));
            want = Some(&sized);
        }
        let Some(a) = want.and_then(|w| w.arr()) else {
            return self.unsupported(
                n,
                "an aggregate where the array bounds are not known from the context",
            );
        };
        let (ty, esize) = (want.unwrap().clone(), a.elem.size() as i64);
        if ty.dynamic() {
            let lone: Vec<SyntaxNode> = n.children().collect();
            let others = matches!(lone.as_slice(), [one] if child(one, K::CHOICES).is_some_and(|c| whole(&c)));
            let value = lone.first().and_then(|one| one.children().last());
            // Elements given one by one: as many as there are, checked against the target
            // where it is assigned.
            if !lone.is_empty()
                && lone.iter().all(|c| child(c, K::CHOICES).is_none())
                && !a.elem.dynamic()
            {
                let counted = a.with(0, false, UNCONSTRAINED);
                return self.aggregate(n, Some(&counted));
            }
            let (true, Some(value), false) = (others, value, a.elem.dynamic()) else {
                // shortcut: `(others => x)` only, the usual way to fill such an array.
                return self.unsupported(
                    n,
                    "this aggregate for an array whose size is only known when the simulation runs",
                );
            };
            let (_, v) = self.expr(&value, Some(&a.elem))?;
            let bytes = self.size_v(&ty);
            let out = self.temp_v(bytes);
            if esize == 1 {
                self.call(rt::rt_fill as *const () as usize, &[out, v, bytes]);
            } else {
                let one = self.addr_of(&a.elem, v);
                let args = [out, one, V::K(esize), bytes];
                self.call(rt::rt_repeat as *const () as usize, &args);
            }
            return Ok((ty, out));
        }
        let out = self.temp(ty.size());
        let mut assocs: Vec<SyntaxNode> = n
            .children()
            .filter(|c| c.kind() == K::ELEMENT_ASSOCIATION)
            .collect();
        // `others` first, so that the other associations overwrite it.
        assocs.sort_by_key(|e| !child(e, K::CHOICES).is_some_and(|c| whole(&c)));
        let mut next = 0;
        for assoc in &assocs {
            let Some(value) = assoc.children().last() else {
                continue;
            };
            let (_, v) = self.expr(&value, Some(&a.elem))?;
            let mut positions = vec![];
            match child(assoc, K::CHOICES) {
                None => {
                    positions.push(next);
                    next += 1;
                }
                Some(c) if whole(&c) => positions.extend(0..a.len as i64),
                Some(c) => {
                    for choice in c.children() {
                        let bounds: Vec<_> = choice.children().collect();
                        let (l, down, len) = match choice.kind() {
                            // `'0' to '1'`: literals of the type of the index.
                            K::RANGE_EXPR if bounds.len() == 2 => {
                                let l = self.kindex(&bounds[0], a)?;
                                let r = self.kindex(&bounds[1], a)?;
                                let down = has(&choice, K::DOWNTO_KW);
                                (
                                    l,
                                    down,
                                    (if down { l - r } else { r - l } + 1).max(0) as u32,
                                )
                            }
                            K::RANGE_EXPR => self.krange(&choice)?,
                            _ => (self.kindex(&choice, a)?, a.down, 1),
                        };
                        let first = if a.down { a.left - l } else { l - a.left };
                        positions.extend(if down == a.down {
                            first..first + len as i64
                        } else {
                            first - len as i64 + 1..first + 1
                        });
                    }
                }
            }
            for pos in positions {
                if pos < 0 || pos >= a.len as i64 {
                    return self.err(assoc, "aggregate element out of the array's range");
                }
                // shortcut: one store per element; emit a fill loop when large memories are initialized this way.
                self.store(out, pos * esize, &a.elem, v);
            }
        }
        Ok((ty, out))
    }

    /// `x'attr` for an attribute of the design: the value that
    /// `attribute attr of x : signal is value;` gives it, or the one for `others` or `all`
    /// of its class in the declarative part where `x` is declared.
    fn user_attribute(&mut self, prefix: &SyntaxNode, attr: &str) -> R<Option<(Ty, V)>> {
        let Some((d, decl)) = self.target(prefix) else {
            return Ok(None);
        };
        if decl.kind == DeclKind::Alias {
            // An alias has the attributes of what it names.
            let node = self.decl_node(decl, &[K::ALIAS_DECL])?;
            return match after(&node, K::IS_KW) {
                Some(named) => self.in_file(decl.file, |fx| fx.user_attribute(&named, attr)),
                None => Ok(None),
            };
        }
        let class = match decl.kind {
            DeclKind::Signal | DeclKind::Port { .. } => K::SIGNAL_KW,
            DeclKind::Constant | DeclKind::Generic { .. } => K::CONSTANT_KW,
            DeclKind::Variable => K::VARIABLE_KW,
            DeclKind::Type => K::TYPE_KW,
            DeclKind::Subtype => K::SUBTYPE_KW,
            DeclKind::Function => K::FUNCTION_KW,
            DeclKind::Procedure => K::PROCEDURE_KW,
            DeclKind::Entity => K::ENTITY_KW,
            DeclKind::Architecture => K::ARCHITECTURE_KW,
            DeclKind::Component => K::COMPONENT_KW,
            DeclKind::Package => K::PACKAGE_KW,
            DeclKind::Configuration => K::CONFIGURATION_KW,
            DeclKind::Label => K::LABEL_KW,
            DeclKind::File => K::FILE_KW,
            DeclKind::EnumLiteral => K::LITERAL_KW,
            DeclKind::PhysicalUnit => K::UNITS_KW,
            _ => K::ERROR,
        };
        // The specification is in the declarative part of what it names, or of its design
        // unit for a port or a generic. One that names it comes before one for the others.
        for (by_name, file) in [(true, decl.file), (true, self.cx.file), (false, decl.file)] {
            let specs = self.cx.roots[file as usize].descendants();
            for spec in specs.filter(|s| s.kind() == K::ATTRIBUTE_SPEC) {
                let found = self.in_file(file, |fx| {
                    let name = tokens(&spec).find(|t| t.kind() == K::IDENT);
                    let entities = child(&spec, K::ENTITY_SPEC);
                    let (Some(name), Some(value), Some(entities)) =
                        (name, after(&spec, K::IS_KW), entities)
                    else {
                        return Ok(None);
                    };
                    let named = tokens(&entities).any(|t| fx.targets(&t).contains(&d));
                    let rest = (has(&entities, K::OTHERS_KW) || has(&entities, K::ALL_KW))
                        && has(&entities, class)
                        && spec
                            .parent()
                            .is_some_and(|part| part.text_range().contains_range(decl.full_range));
                    if identifier_key(name.text()) != attr || !(if by_name { named } else { rest })
                    {
                        return Ok(None);
                    }
                    // The type is the one of `attribute attr : type;`.
                    let declared = fx.targets(&name).first().copied();
                    let declared = declared.map(|a| fx.cx.decl(a)).transpose()?;
                    let Some(declared) = declared else {
                        return Ok(None);
                    };
                    let node = fx.decl_node(declared, &[K::ATTRIBUTE_DECL])?;
                    let ty = match after(&node, K::COLON) {
                        Some(mark) => fx.in_file(declared.file, |fx| fx.marked(&mark))?,
                        None => return Ok(None),
                    };
                    Ok(Some(fx.expr(&value, Some(&ty))?))
                })?;
                if found.is_some() {
                    return Ok(found);
                }
            }
        }
        Ok(None)
    }

    fn attribute(&mut self, n: &SyntaxNode, args: &[SyntaxNode]) -> R<(Ty, V)> {
        let attr = attr_name(n);
        let Some(prefix) = n.children().next() else {
            return self.err(n, "attribute without a prefix");
        };
        let int = |v: i64| Ok((WIDE, V::K(v)));
        match attr.as_str() {
            "event" => {
                let (p, net) = self.signal(&prefix)?;
                let v = self.call(
                    rt::rt_event as *const () as usize,
                    &[V::K(net as i64), p.noff, V::K(p.ty.size() as i64)],
                );
                Ok((self.bool_ty(), v))
            }
            "length" | "left" | "right" | "high" | "low" => {
                let ty = self.dim_ty(n, args)?;
                if let (
                    Ty::Int(..) | Ty::Enum(..) | Ty::Real(..) | Ty::Time(..),
                    Some((left, down, right)),
                ) = (&ty, self.type_range(&prefix)?)
                {
                    let v = match attr.as_str() {
                        "left" => left,
                        "right" => right,
                        "high" | "low" if (attr == "high") == down => left,
                        "high" | "low" => right,
                        _ => return self.err(n, "'length of something that is not an array"),
                    };
                    return Ok((ty, v));
                }
                match (&ty, attr.as_str()) {
                    (Ty::Arr(a), _) if a.dynamic != 0 => {
                        let (mut left, mut right, len) = self.bounds(a);
                        if matches!(attr.as_str(), "left" | "right") {
                            (left, right) = (self.mirrored(a, left), self.mirrored(a, right));
                        }
                        let first = (attr == "low") == a.down;
                        let v = match attr.as_str() {
                            "length" => len,
                            "left" => left,
                            "right" => right,
                            // The low bound of a descending range is its right one.
                            _ if first => right,
                            _ => left,
                        };
                        let index = self.index_ty(a).filter(|_| attr != "length");
                        Ok((index.unwrap_or(WIDE), v))
                    }
                    (Ty::Arr(a), "length") => int(a.len as i64),
                    (Ty::Arr(a), _) => {
                        let v = match attr.as_str() {
                            "left" => a.left,
                            "right" => a.right(),
                            "high" => a.left.max(a.right()),
                            _ => a.left.min(a.right()),
                        };
                        // A bound is a value of the index type: `level'image(v'left)`.
                        Ok((self.index_ty(a).unwrap_or(WIDE), V::K(v)))
                    }
                    (Ty::Int(left, _), "left") => int(*left),
                    (Ty::Int(_, right), "right") => int(*right),
                    (Ty::Int(left, right), "high") => int(*left.max(right)),
                    (Ty::Int(left, right), "low") => int(*left.min(right)),
                    (Ty::Enum(..), "left" | "low") => Ok((ty, V::K(0))),
                    (Ty::Enum(d, ..), "right" | "high") => {
                        Ok((ty.clone(), V::K(self.cx.literals(*d)?.len() as i64 - 1)))
                    }
                    (Ty::Time(left, right), "left" | "low") => Ok((
                        TIME,
                        V::K(if attr == "left" {
                            *left
                        } else {
                            *left.min(right)
                        }),
                    )),
                    (Ty::Time(left, right), "right" | "high") => Ok((
                        TIME,
                        V::K(if attr == "right" {
                            *right
                        } else {
                            *left.max(right)
                        }),
                    )),
                    (Ty::Real(..), "left" | "low") => Ok((ty, V::K(f64::MIN.to_bits() as i64))),
                    (Ty::Real(..), "right" | "high") => Ok((ty, V::K(f64::MAX.to_bits() as i64))),
                    _ => self.unsupported(n, &format!("'{attr} of this type")),
                }
            }
            "pos" | "val" => {
                let ty = self.prefix_ty(&prefix)?;
                let [arg] = args else {
                    return self.err(n, "expected one argument");
                };
                let (_, v) = self.expr(arg, Some(&ty))?;
                Ok((if attr == "pos" { WIDE } else { ty }, v))
            }
            "image" => self.unsupported(n, "'image outside of a report message"),
            "delayed" | "transaction" => {
                let whole = n.parent().filter(|_| !args.is_empty()).unwrap_or(n.clone());
                let p = self.place(&whole)?;
                Ok(self.load(&p))
            }
            // shortcut: 'stable and 'quiet are values read when asked for, not signals: a
            // process cannot wait on them.
            "last_value" | "last_event" | "last_active" | "active" | "stable" | "quiet" => {
                // `S'stable(t)` and `S'quiet(t)` are signals: what reads one waits on it.
                let fixed = match args {
                    [t] => self.kint(t).ok(),
                    _ => Some(0),
                };
                if let (true, Some(t)) = (matches!(attr.as_str(), "stable" | "quiet"), fixed) {
                    let calm = Some((t.max(0) as u64, attr == "quiet"));
                    let p = self.history(&prefix, None, false, calm)?.1;
                    return Ok(self.load(&p));
                }
                let (track, p) = self.history(&prefix, None, false, None)?;
                let t = match args {
                    [t] => self.expr(t, None)?.1,
                    _ => V::K(0),
                };
                let what = [
                    "last_value",
                    "last_event",
                    "last_active",
                    "active",
                    "stable",
                ];
                let what = what.iter().position(|w| *w == attr).unwrap_or(5) as i64;
                let v = self.call(
                    rt::rt_track as *const () as usize,
                    &[V::K(track), V::K(what), t],
                );
                Ok(match attr.as_str() {
                    "last_value" if p.ty.composite() => (p.ty, v),
                    "last_value" => (p.ty.clone(), self.load_at(v, &p.ty)),
                    "last_event" | "last_active" => (TIME, v),
                    _ => (self.bool_ty(), v),
                })
            }
            // The value that this process drives the signal with.
            "driving_value" => {
                let p = self.place(&prefix)?;
                let drv = p.sig.and_then(|net| self.drv.get(&net).copied());
                let Some(drv) = drv else {
                    return self.err(
                        n,
                        "'driving_value of a signal that this process does not drive",
                    );
                };
                let at = self.call(
                    rt::rt_driving as *const () as usize,
                    &[V::K(drv as i64), p.noff],
                );
                Ok(match p.ty.composite() {
                    true => (p.ty, at),
                    false => (p.ty.clone(), self.load_at(at, &p.ty)),
                })
            }
            // shortcut: no check that the result is in the range of the type.
            "succ" | "pred" | "leftof" | "rightof" => {
                let ty = self.prefix_ty(&prefix)?;
                let [arg] = args else {
                    return self.err(n, "expected one argument");
                };
                let down = matches!(self.type_range(&prefix)?, Some((_, true, _)));
                let (_, v) = self.expr(arg, Some(&ty))?;
                let up = match attr.as_str() {
                    "succ" => true,
                    "pred" => false,
                    side => (side == "rightof") != down,
                };
                Ok((ty, self.ibin(Op::Add, v, V::K(if up { 1 } else { -1 }))))
            }
            "ascending" => {
                let down = match self.prefix_ty(&prefix)? {
                    Ty::Arr(a) => {
                        self.counted_up(&a);
                        a.down
                    }
                    _ => matches!(self.type_range(&prefix)?, Some((_, true, _))),
                };
                Ok((self.bool_ty(), V::K(!down as i64)))
            }
            // The value that a text names: `integer'value("12")`.
            "value" => {
                let ty = self.prefix_ty(&prefix)?;
                let [arg] = args else {
                    return self.err(n, "expected one argument");
                };
                let (text, v) = self.expr(arg, None)?;
                let kind = match &ty {
                    Ty::Int(..) => -1,
                    Ty::Real(..) => -2,
                    Ty::Time(..) => -3,
                    Ty::Enum(d, ..) => self.cx.enum_table(*d)? as i64,
                    _ => return self.unsupported(n, "'value of this type"),
                };
                let len = self.size_v(&text);
                let args = [v, len, V::K(kind), V::K(self.loc)];
                Ok((ty, self.call(rt::rt_value as *const () as usize, &args)))
            }
            "simple_name" | "path_name" | "instance_name" => {
                let name = last_ident(&prefix).map(|t| identifier_key(t.text()));
                let name = name.unwrap_or_default();
                let mut text = String::new();
                let package = self.target(&prefix).filter(|(_, x)| {
                    matches!(x.kind, DeclKind::Package | DeclKind::PackageInstance)
                });
                if let (Some((d, _)), true) = (package, attr != "simple_name") {
                    // A package is under its library, not under the design: `:lib:name:`.
                    let library = &self.cx.an.units()[d.unit as usize].library;
                    text = format!(":{library}:{name}:");
                } else if attr != "simple_name" {
                    // `:top(arch):label@entity(arch):name`; 'path_name leaves the units out.
                    let mut path = String::new();
                    for part in self.cx.path.split('/').skip(1) {
                        path = format!("{path}/{part}");
                        text += &match self.cx.insts.get(&path) {
                            Some(design) if attr == "path_name" => {
                                let top = design.split('(').next().unwrap_or(part);
                                format!(
                                    ":{}",
                                    if path.matches('/').count() == 1 {
                                        top
                                    } else {
                                        part
                                    }
                                )
                            }
                            Some(design) if path.matches('/').count() == 1 => format!(":{design}"),
                            Some(design) => format!(":{part}@{design}"),
                            None => format!(":{part}"),
                        };
                    }
                    // An object of a process is under the label of the process.
                    let mut around = self.target(&prefix).and_then(|(_, x)| x.parent);
                    let mut labels = vec![];
                    while let Some(p) = around.and_then(|p| self.cx.an.decl(p)) {
                        if p.kind != DeclKind::Label {
                            break;
                        }
                        labels.push(format!(":{}", p.name));
                        around = p.parent;
                    }
                    text.extend(labels.into_iter().rev());
                    text.push(':');
                    // The entity or architecture itself is the instance: nothing after it.
                    let unit = self.target(&prefix).is_some_and(|(_, x)| {
                        matches!(x.kind, DeclKind::Entity | DeclKind::Architecture)
                    });
                    if !unit {
                        text += &name;
                    }
                } else {
                    text += &name;
                }
                let data = self.cx.k.alloc(text.len());
                // SAFETY: `data` was just allocated with this length.
                unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), data, text.len()) };
                let string = Arr {
                    base: self.cx.string,
                    elem: Ty::Enum(self.cx.character, 0, 255),
                    left: 1,
                    down: false,
                    len: text.len() as u32,
                    dynamic: 0,
                };
                Ok((Ty::Arr(Rc::new(string)), V::K(data as i64)))
            }
            _ => match (self.user_attribute(&prefix, &attr)?, n.parent()) {
                (Some(value), _) if args.is_empty() => Ok(value),
                // `x'attr(1)`: an element of the value.
                (Some(_), Some(call)) => {
                    let p = self.place(&call)?;
                    Ok(self.load(&p))
                }
                _ => self.unsupported(n, &format!("the attribute '{attr}")),
            },
        }
    }

    /// The functions of `std` and `ieee` that the kernel implements.
    fn builtin(&mut self, n: &SyntaxNode, decl: &Decl, args: &[SyntaxNode]) -> R<(Ty, V)> {
        let name = decl.name.as_str();
        let argc = |fx: &Self, count: usize| {
            if args.len() == count {
                Ok(())
            } else {
                fx.err(n, &format!("`{name}` takes {count} argument(s)"))
            }
        };
        // The length of the result: a number, or the length of a vector.
        let length = |fx: &mut Self, arg: &SyntaxNode| -> R<V> {
            match fx.expr(arg, None)? {
                (Ty::Arr(a), _) => Ok(fx.bounds(&a).2),
                (_, V::K(k)) if k < 0 => fx.err(arg, "a negative length"),
                (_, len) => Ok(len),
            }
        };
        let vector = |fx: &Self, ty: &Ty| -> R<i64> {
            match fx.cx.cls(ty) {
                Cls::Uns | Cls::BUns => Ok(fx.of_bits(ty)),
                Cls::Sgn | Cls::BSgn => Ok(1 | fx.of_bits(ty)),
                _ => fx.err(n, &format!("`{name}` expects an unsigned or signed value")),
            }
        };
        match name {
            // std_logic_misc: the elements of a vector combined into one.
            "and_reduce" | "or_reduce" | "xor_reduce" | "nand_reduce" | "nor_reduce"
            | "xnor_reduce" => {
                argc(self, 1)?;
                let (ty, v) = self.expr(&args[0], None)?;
                let elem = ty.arr().map(|a| a.elem.clone());
                let Some(elem) = elem.filter(|e| self.cx.cls(e) == Cls::Logic) else {
                    return self.err(n, &format!("`{name}` expects a std_logic vector"));
                };
                // What an empty vector gives: '1' for `and`, '0' otherwise.
                let (table, start) = match name {
                    "and_reduce" | "nand_reduce" => (&rt::AND, 3),
                    "or_reduce" | "nor_reduce" => (&rt::OR, 2),
                    _ => (&rt::XOR, 2),
                };
                let size = self.size_v(&ty);
                let table = V::K(table.as_ptr() as i64);
                let args = [table, v, size, V::K(start)];
                let mut v = self.call(rt::rt_vec_reduce as *const () as usize, &args);
                if matches!(name, "nand_reduce" | "nor_reduce" | "xnor_reduce") {
                    let at = self.ibin(Op::Add, V::K(rt::NOT.as_ptr() as i64), v);
                    v = self.load_at(at, &elem);
                }
                Ok((elem, v))
            }
            "rising_edge" | "falling_edge" => {
                argc(self, 1)?;
                let (p, net) = self.signal(&args[0])?;
                let bit = 2 * matches!(self.cx.cls(&p.ty), Cls::Bit | Cls::Bool) as i64;
                let v = self.call(
                    rt::rt_edge as *const () as usize,
                    &[
                        V::K(net as i64),
                        p.noff,
                        V::K((name == "rising_edge") as i64 | bit),
                    ],
                );
                Ok((self.bool_ty(), v))
            }
            "endfile" => {
                argc(self, 1)?;
                let (_, f) = self.expr(&args[0], None)?;
                Ok((
                    self.bool_ty(),
                    self.call(rt::rt_endfile as *const () as usize, &[f, V::K(self.loc)]),
                ))
            }
            "to_bit" | "to_bitvector" | "to_stdulogic" | "to_stdulogicvector"
            | "to_stdlogicvector" | "to_sulv" | "to_slv" | "to_bv" | "to_x01" | "to_x01z"
            | "to_ux01" => {
                // The optional `xmap` of to_bit is taken as its default, '0'.
                if args.is_empty() {
                    return self.err(n, &format!("`{name}` needs an argument"));
                }
                // With a size, the value is a number: says which overload of a call is meant.
                let number = (args.len() == 2).then_some(WORD);
                let (from, v) = self.expr(&args[0], number.as_ref())?;
                if let (Ty::Int(..), [_, size], Some(d)) = (&from, args, decl.subtype) {
                    // numeric_std_unsigned: a number as a vector of `size` elements.
                    let len = length(self, size)?;
                    let Ty::Arr(a) = self.mark(d)? else {
                        return self.err(n, "internal: unknown result type");
                    };
                    let out = self.temp_v(len);
                    self.number_into(&a, out, len, v);
                    let left = self.ibin(Op::Sub, len, V::K(1));
                    return Ok((self.sized(&a, left, true, len), out));
                }
                let table: &'static [u8] = match name {
                    "to_x01" => &[1, 1, 2, 3, 1, 1, 2, 3, 1],
                    "to_x01z" => &[1, 1, 2, 3, 4, 1, 2, 3, 1],
                    "to_ux01" => &[0, 1, 2, 3, 1, 1, 2, 3, 1],
                    "to_bit" | "to_bitvector" | "to_bv" => &[0, 0, 0, 1, 0, 0, 0, 1, 0],
                    _ => &[2, 3],
                };
                let table = V::K(table.as_ptr() as i64);
                let to = match (name, decl.subtype) {
                    ("to_x01" | "to_x01z" | "to_ux01", _) => from.clone(),
                    (_, Some(d)) => self.mark(d)?,
                    _ => return self.err(n, "internal: unknown result type"),
                };
                match (&from, &to) {
                    (Ty::Arr(_), Ty::Arr(t)) => {
                        let len = self.size_v(&from);
                        let out = self.temp_v(len);
                        self.call(rt::rt_map as *const () as usize, &[out, v, len, table]);
                        let left = self.ibin(Op::Sub, len, V::K(1));
                        Ok((self.sized(t, left, true, len), out))
                    }
                    (Ty::Enum(..), Ty::Enum(..)) => {
                        let at = self.ibin(Op::Add, table, v);
                        Ok((to.clone(), self.load_at(at, &to)))
                    }
                    _ => self.unsupported(n, &format!("`{name}` on this type")),
                }
            }
            "to_01" if !args.is_empty() => {
                // A character literal has the type that this overload returns.
                let el = self.cx.roots[decl.file as usize].covering_element(decl.full_range);
                let spec = el.as_node().cloned().or_else(|| el.parent());
                let want = match args[0].kind() {
                    K::LITERAL => spec.and_then(|s| self.returned(n, decl.file, &s)),
                    _ => None,
                };
                let (ty, v) = self.expr(&args[0], want.as_ref())?;
                let el = ty.arr().map_or(&ty, |a| &a.elem).clone();
                let xmap = match args.get(1) {
                    Some(x) => self.expr(x, Some(&el))?.1,
                    None => V::K(2),
                };
                if let Ty::Enum(..) = ty {
                    // std_logic_1164: one element, by the same rule.
                    let (at, out) = (self.addr_of(&ty, v), self.temp_v(V::K(1)));
                    self.call(
                        rt::rt_to_01 as *const () as usize,
                        &[out, at, V::K(1), xmap],
                    );
                    return Ok((ty.clone(), self.load_at(out, &ty)));
                }
                if ty.arr().is_none() {
                    return self.err(n, "`to_01` expects a vector or an element of one");
                }
                let len = self.size_v(&ty);
                let out = self.temp_v(len);
                self.call(rt::rt_to_01 as *const () as usize, &[out, v, len, xmap]);
                let left = self.ibin(Op::Sub, len, V::K(1));
                Ok((self.sized(ty.arr().unwrap(), left, true, len), out))
            }
            "is_x" => {
                argc(self, 1)?;
                let (ty, v) = self.expr(&args[0], None)?;
                let (at, len) = (self.addr_of(&ty, v), self.size_v(&ty));
                let v = self.call(rt::rt_is_x as *const () as usize, &[at, len]);
                Ok((self.bool_ty(), v))
            }
            // Element by element, where '-' matches anything: what `?=` gives is '1'.
            "std_match" => {
                argc(self, 2)?;
                let (lt, lv) = self.expr(&args[0], None)?;
                let (rt_, rv) = self.expr(&args[1], Some(&lt))?;
                self.same_size(n, &lt, &rt_)?;
                let size = self.size_v(&lt);
                let (a, b) = (self.addr_of(&lt, lv), self.addr_of(&rt_, rv));
                let v = self.call(rt::rt_match as *const () as usize, &[a, b, size, V::K(0)]);
                Ok((self.bool_ty(), self.ibin(Op::Eq, v, V::K(3))))
            }
            "find_leftmost" | "find_rightmost" => {
                argc(self, 2)?;
                let (ty, v) = self.expr(&args[0], None)?;
                vector(self, &ty)?;
                let arr = ty.arr().unwrap().clone();
                let (_, y) = self.expr(&args[1], Some(&arr.elem))?;
                let (left, _, len) = self.bounds(&arr);
                let side = V::K((name == "find_rightmost") as i64);
                let args = [v, len, y, left, V::K(arr.down as i64), side];
                let v = self.call(rt::rt_find as *const () as usize, &args);
                Ok((WIDE, v))
            }
            _ if rt::MATH.contains(&name) => {
                let mut vals = [V::K(0); 2];
                for (slot, arg) in vals.iter_mut().zip(args) {
                    let (ty, v) = self.expr(arg, None)?;
                    if ty != REAL {
                        return self.unsupported(n, &format!("`{name}` on this type"));
                    }
                    *slot = v;
                }
                let name = match (name, args.len()) {
                    ("arctan", 2) => "arctan2",
                    ("log", 2) => "logb",
                    _ => name,
                };
                let code = rt::R_MATH + rt::MATH.iter().position(|f| *f == name).unwrap() as i64;
                Ok((REAL, self.real(code, vals[0], vals[1])))
            }
            // Of the elements of one array of scalars.
            "maximum" | "minimum" if args.len() == 1 => {
                let (ty, v) = self.expr(&args[0], None)?;
                let Some(elem) = ty.arr().map(|a| a.elem.clone()).filter(|e| !e.composite()) else {
                    return self.err(
                        n,
                        &format!("`{name}` of one value expects an array of scalars"),
                    );
                };
                let len = self.size_v(&ty);
                let real = V::K((elem == REAL) as i64);
                let larger = V::K((name == "maximum") as i64);
                let size = V::K(elem.size() as i64);
                let v = self.call(
                    rt::rt_extreme as *const () as usize,
                    &[v, len, size, real, larger],
                );
                Ok((elem, v))
            }
            "maximum" | "minimum" => {
                argc(self, 2)?;
                let (mut ty, mut a, tb, mut b);
                if needs_ctx(&args[0]) && !needs_ctx(&args[1]) {
                    (tb, b) = self.expr(&args[1], None)?;
                    (ty, a) = self.expr(&args[0], Some(&tb))?;
                } else {
                    (ty, a) = self.expr(&args[0], None)?;
                    (tb, b) = self.expr(&args[1], Some(&ty))?;
                }
                let larger = name == "maximum";
                let (ca, cb) = (self.cx.cls(&ty), self.cx.cls(&tb));
                let numeric = |c: Cls| matches!(c, Cls::Uns | Cls::Sgn | Cls::BUns | Cls::BSgn);
                let first = if numeric(ca) || numeric(cb) {
                    // numeric_std: both at the longer length, an integer at that of the vector.
                    let vec = if numeric(ca) { ty.clone() } else { tb.clone() };
                    let signed = V::K(
                        matches!(self.cx.cls(&vec), Cls::Sgn | Cls::BSgn) as i64
                            | self.of_bits(&vec),
                    );
                    if ty.dynamic() || tb.dynamic() {
                        return self
                            .unsupported(n, &format!("`{name}` on vectors sized by the code"));
                    }
                    let len = match (numeric(ca), numeric(cb)) {
                        (true, true) => ty.size().max(tb.size()),
                        _ => vec.size(),
                    };
                    let out =
                        vec.arr()
                            .ok_or("internal: not an array")?
                            .with(len as i64 - 1, true, len);
                    for (t, v) in [(&ty, &mut a), (&tb, &mut b)] {
                        let wide = self.temp(len);
                        match self.cx.cls(t) {
                            Cls::Int => {
                                let a = vec.arr().ok_or("internal: not an array")?.clone();
                                self.number_into(&a, wide, V::K(len as i64), *v);
                                V::K(0)
                            }
                            Cls::Uns | Cls::Sgn | Cls::BUns | Cls::BSgn => self.call(
                                rt::rt_num_resize as *const () as usize,
                                &[wide, V::K(len as i64), *v, V::K(t.size() as i64), signed],
                            ),
                            _ => return self.unsupported(n, &format!("`{name}` on these types")),
                        };
                        *v = wide;
                    }
                    ty = out;
                    let len = V::K(len as i64);
                    self.call(
                        rt::rt_num_cmp as *const () as usize,
                        &[
                            V::K(if larger { 4 } else { 2 }),
                            a,
                            len,
                            signed,
                            b,
                            len,
                            signed,
                        ],
                    )
                } else if ty == REAL && tb == REAL {
                    let (x, y) = if larger { (b, a) } else { (a, b) };
                    self.real(rt::R_LT, x, y)
                } else if matches!(ty, Ty::Int(..) | Ty::Time(..) | Ty::Enum(..)) {
                    self.ibin(if larger { Op::Gt } else { Op::Lt }, a, b)
                } else if ty == tb && ty.arr().is_some_and(|x| matches!(x.elem, Ty::Enum(..))) {
                    let size = self.size_v(&ty);
                    self.call(
                        rt::rt_arr_cmp as *const () as usize,
                        &[V::K(if larger { 4 } else { 2 }), a, size, b, size],
                    )
                } else {
                    return self.unsupported(n, &format!("`{name}` on this type"));
                };
                Ok((
                    ty,
                    match (first, a, b) {
                        (V::K(k), _, _) => {
                            if k != 0 {
                                a
                            } else {
                                b
                            }
                        }
                        _ => {
                            let (c, x, y) = (self.val(first), self.val(a), self.val(b));
                            V::S(self.b.ins().select(c, x, y))
                        }
                    },
                ))
            }
            "now" => Ok((TIME, self.call(rt::rt_now as *const () as usize, &[]))),
            // The kernel counts femtoseconds.
            "resolution_limit" => Ok((TIME, V::K(1))),
            "to_integer" => {
                argc(self, 1)?;
                let (ty, v) = self.expr(&args[0], None)?;
                let signed = vector(self, &ty)?;
                let size = self.size_v(&ty);
                Ok((
                    WIDE,
                    self.call(
                        rt::rt_num_to_int as *const () as usize,
                        &[v, size, V::K(signed)],
                    ),
                ))
            }
            "to_unsigned" | "to_signed" => {
                argc(self, 2)?;
                let (_, v) = self.expr(&args[0], Some(&WORD))?;
                let len = length(self, &args[1])?;
                let Some(Ty::Arr(a)) = decl.subtype.map(|d| self.mark(d)).transpose()? else {
                    return self.err(n, "internal: unknown result type");
                };
                let out = self.temp_v(len);
                self.number_into(&a, out, len, v);
                let left = self.ibin(Op::Sub, len, V::K(1));
                Ok((self.sized(&a, left, true, len), out))
            }
            "resize" => {
                argc(self, 2)?;
                let (ty, v) = self.expr(&args[0], None)?;
                let signed = vector(self, &ty)?;
                let len = length(self, &args[1])?;
                let out = self.temp_v(len);
                let size = self.size_v(&ty);
                self.call(
                    rt::rt_num_resize as *const () as usize,
                    &[out, len, v, size, V::K(signed)],
                );
                let left = self.ibin(Op::Sub, len, V::K(1));
                Ok((self.sized(ty.arr().unwrap(), left, true, len), out))
            }
            "shift_left" | "shift_right" | "rotate_left" | "rotate_right" => {
                argc(self, 2)?;
                let (ty, v) = self.expr(&args[0], None)?;
                let signed = vector(self, &ty)?;
                let (_, count) = self.expr(&args[1], None)?;
                let size = self.size_v(&ty);
                let out = self.temp_v(size);
                let right = V::K(
                    ["shift_left", "shift_right", "rotate_left", "rotate_right"]
                        .iter()
                        .position(|f| *f == name)
                        .unwrap() as i64,
                );
                self.call(
                    rt::rt_num_shift as *const () as usize,
                    &[right, out, v, size, V::K(signed), count],
                );
                Ok((ty, out))
            }
            // std_logic_arith, and std_logic_unsigned or std_logic_signed over it.
            "conv_integer" => {
                argc(self, 1)?;
                // `conv_integer('1')`: the only scalar it takes is a std_ulogic.
                let logic = (self.cx.an.decls())
                    .find(|(id, d)| d.name == "std_ulogic" && self.cx.std_name(*id).is_some())
                    .filter(|_| needs_ctx(&args[0]));
                let hint = logic.map(|(id, _)| Ty::Enum(id, 0, 255));
                let (ty, v) = self.expr(&args[0], hint.as_ref())?;
                let v = match &ty {
                    Ty::Int(..) => v,
                    // A std_ulogic: 1 for '1'.
                    Ty::Enum(..) => self.ibin(Op::Eq, v, V::K(3)),
                    _ => {
                        let signed = vector(self, &ty)?;
                        let size = self.size_v(&ty);
                        self.call(
                            rt::rt_num_to_int as *const () as usize,
                            &[v, size, V::K(signed)],
                        )
                    }
                };
                Ok((WIDE, v))
            }
            "conv_unsigned" | "conv_signed" | "conv_std_logic_vector" | "ext" | "sxt" => {
                argc(self, 2)?;
                // A literal is of the type of the result: `sxt("1010", 8)`.
                let hint = match decl.subtype.filter(|_| needs_ctx(&args[0])) {
                    Some(d) => Some(self.mark(d)?),
                    None => None,
                };
                let (from, v) = self.expr(&args[0], hint.as_ref())?;
                let len = length(self, &args[1])?;
                let to = match (name, decl.subtype) {
                    ("ext" | "sxt", _) => from.clone(),
                    (_, Some(d)) => self.mark(d)?,
                    _ => return self.err(n, "internal: unknown result type"),
                };
                let Some(a) = to.arr() else {
                    return self.err(n, &format!("`{name}` expects a vector"));
                };
                let out = self.temp_v(len);
                match &from {
                    Ty::Arr(_) => {
                        let signed = match name {
                            "ext" => 0,
                            "sxt" => 1,
                            _ => vector(self, &from)?,
                        };
                        let size = self.size_v(&from);
                        self.call(
                            rt::rt_num_resize as *const () as usize,
                            &[out, len, v, size, V::K(signed)],
                        );
                    }
                    _ => {
                        let v = match &from {
                            Ty::Enum(..) => self.ibin(Op::Eq, v, V::K(3)),
                            _ => v,
                        };
                        self.call(rt::rt_num_from_int as *const () as usize, &[out, len, v]);
                    }
                }
                let left = self.ibin(Op::Sub, len, V::K(1));
                Ok((self.sized(a, left, true, len), out))
            }
            "shl" | "shr" => {
                argc(self, 2)?;
                let (ty, v) = self.expr(&args[0], None)?;
                let signed = vector(self, &ty)?;
                // A literal count is a vector of the same element type.
                let hint = needs_ctx(&args[1]).then(|| ty.clone());
                let (cty, count) = self.expr(&args[1], hint.as_ref())?;
                let csize = self.size_v(&cty);
                let count = self.call(
                    rt::rt_num_to_int as *const () as usize,
                    &[count, csize, V::K(0)],
                );
                let size = self.size_v(&ty);
                let out = self.temp_v(size);
                self.call(
                    rt::rt_num_shift as *const () as usize,
                    &[
                        V::K((name == "shr") as i64),
                        out,
                        v,
                        size,
                        V::K(signed),
                        count,
                    ],
                );
                Ok((ty, out))
            }
            _ => self.unsupported(n, &format!("the function `{name}`")),
        }
    }

    /// A function call: the user's function that accepts the arguments, else one of `std` or `ieee`.
    fn call_fn(
        &mut self,
        n: &SyntaxNode,
        ids: &[DeclId],
        call: Option<&SyntaxNode>,
        want: Option<&Ty>,
    ) -> R<(Ty, V)> {
        let head = call.and_then(|c| c.children().next()).unwrap_or(n.clone());
        if let Some(call) = call.filter(|c| self.indexes_result(ids, c, want)) {
            self.index_call = Some(call.text_range());
            let p = self.place(call)?;
            return Ok(self.load(&p));
        }
        self.on_object(&head, |fx| fx.call_function(n, ids, call, want))
    }

    /// The variable of a package, made when it is first used: a shared variable.
    fn package_variable(&mut self, d: DeclId, decl: &Decl) -> R<Obj> {
        let first = self.cx.k.allocated();
        // Asked for by its own initial values (a function called there reaches the object
        // through its package): what it holds so far.
        if let Some((_, level)) = self.cx.making.iter().find(|m| m.0 == d) {
            return Ok(Obj::Prot(Rc::new(self.cx.partial[*level].clone())));
        }
        let node = self.decl_node(decl, &[K::VARIABLE_DECL])?;
        self.cx.making.push((d, self.cx.partial.len()));
        let obj = self.in_file(decl.file, |fx| {
            let ind = child(&node, K::SUBTYPE_INDICATION)
                .ok_or("internal: variable without a subtype")?;
            let ty = fx.subtype(&ind)?;
            if let Ty::Prot(t) = ty {
                return fx.new_protected(t);
            }
            let size = ty.size() as usize;
            let at = fx.cx.k.alloc(size.max(8));
            // SAFETY: `at` was just allocated with at least `size` bytes.
            let bytes = unsafe { std::slice::from_raw_parts_mut(at, size) };
            ty.default_init(bytes);
            match after(&node, K::COLON_EQ).map(|init| fx.eager(Some(&ty), &init)) {
                // SAFETY: a scalar is 1 or 8 bytes of the 8 at least that were allocated.
                Some(Ok(Obj::Const(k, _))) => unsafe { *(at as *mut i64) = k },
                // SAFETY: both are `size` bytes long.
                Some(Ok(Obj::Mem(from, _))) => unsafe {
                    std::ptr::copy_nonoverlapping(from as *const u8, at, size)
                },
                Some(Err(e)) => return Err(e),
                _ => {}
            }
            Ok(Obj::Mem(at as usize, ty))
        });
        self.cx.making.pop();
        let obj = obj?;
        // Not the memory of a call of the subprogram being compiled apart, if any.
        let made = (first, self.cx.k.allocated());
        self.cx.k.lasting.push(made);
        self.cx.set_global(d, obj.clone());
        self.cx.vars.insert(d);
        Ok(obj)
    }

    /// A signal of a package: made at first use, under the name of its package.
    fn package_signal(&mut self, d: DeclId, decl: &Decl) -> R<Obj> {
        let node = self.decl_node(decl, &[K::SIGNAL_DECL])?;
        let unit = (self.cx.an.units().get(d.unit as usize)).map(|u| identifier_key(&u.name));
        let path = format!("/{}", unit.unwrap_or_default());
        let (file, saved) = (decl.file, self.cx.file);
        let outer = std::mem::replace(&mut self.cx.path, path);
        let first = self.cx.k.allocated();
        // shortcut: the signals of two instances of a generic package have the same path,
        // name them after the instance when a design shows both in the waves.
        let made = scratch(self.cx, |fx| {
            fx.cx.file = file;
            fx.decl(&node)?;
            // Every signal of the declaration, kept for this instance of the package only.
            let mut made = vec![];
            for id in child(&node, K::IDENT_LIST).iter().flat_map(idents) {
                let each = fx.decl_at(&id)?;
                made.extend(fx.cx.scope.remove(&each).map(|obj| (each, obj)));
            }
            Ok((made, true))
        });
        self.cx.file = saved;
        self.cx.path = outer;
        let made = made?;
        // Not the memory of a call of the subprogram being compiled apart, if any.
        self.cx.k.lasting.push((first, self.cx.k.allocated()));
        for (each, obj) in &made {
            self.cx.set_global(*each, obj.clone());
        }
        let obj = made.into_iter().find(|(each, _)| *each == d);
        Ok(obj.ok_or("internal: signal without an object")?.1)
    }

    /// A file of a package: made, and opened if its declaration says so, at first use.
    fn package_file(&mut self, d: DeclId, decl: &Decl) -> R<Obj> {
        let node = self.decl_node(decl, &[K::FILE_DECL])?;
        let (file, saved) = (decl.file, self.cx.file);
        let obj = scratch(self.cx, |fx| {
            fx.cx.file = file;
            fx.decl(&node)?;
            Ok((fx.cx.scope.get(&d).cloned(), true))
        });
        self.cx.file = saved;
        let obj = obj?.ok_or("internal: file without an object")?;
        self.cx.set_global(d, obj.clone());
        self.cx.vars.insert(d);
        Ok(obj)
    }

    /// The body of a protected type, from its declaration `type t is protected`: in the
    /// same declarative part, or in the body of the package.
    fn protected_body(
        &self,
        type_decl: &SyntaxNode,
        file: FileId,
        within: DeclId,
    ) -> R<(FileId, SyntaxNode)> {
        let name = idents(type_decl)
            .next()
            .map(|t| identifier_key(t.text()).to_string());
        let body_in = |region: &SyntaxNode| {
            region.children().find_map(|c| {
                let def = c.children().next().filter(|_| c.kind() == K::TYPE_DECL)?;
                let same = idents(&c)
                    .next()
                    .map(|t| identifier_key(t.text()).to_string())
                    == name;
                (def.kind() == K::PROTECTED_TYPE_BODY && same).then_some(def)
            })
        };
        let here = type_decl.parent().as_ref().and_then(body_in);
        let found = here.map(|b| (file, b)).or_else(|| {
            let (file, body) = self.package_body(within)?;
            Some((file, body_in(&body)?))
        });
        found.ok_or_else(|| "this protected type has no body".to_string())
    }

    /// An object of the protected type `t`: the variables of its body, made now.
    // shortcut: one object for each declaration, also for a variable of a subprogram, which
    // should get a new one at each call; make it when the code runs if a design needs that.
    fn new_protected(&mut self, t: DeclId) -> R<Obj> {
        let decl = self.cx.decl(t)?;
        let node = self.decl_node(decl, &[K::TYPE_DECL])?;
        let (file, body) = self.protected_body(&node, decl.file, t)?;
        let saved = self.cx.file;
        // A type of a generic package: of the instance being compiled, or of the one that
        // the type mark just named.
        let inst = self.cx.generic_of(t).and_then(|g| {
            let now = self.cx.cur_inst.get(&g).map(|i| (g, *i));
            now.or(self.cx.last_inst.filter(|l| l.0 == g))
        });
        let outer = inst.map(|(g, i)| (g, self.cx.cur_inst.insert(g, i)));
        let level = self.cx.partial.len();
        self.cx.partial.push(vec![]);
        let objects = [K::VARIABLE_DECL, K::CONSTANT_DECL, K::FILE_DECL];
        // Each declaration runs before the next is compiled: an initial value may call a
        // method, which reads what is declared above it.
        let vars = (body.children().filter(|c| objects.contains(&c.kind()))).try_for_each(|decl| {
            scratch(self.cx, |fx| {
                fx.cx.file = file;
                fx.decl(&decl)?;
                for id in child(&decl, K::IDENT_LIST).iter().flat_map(idents) {
                    let d = fx.decl_at(&id)?;
                    let obj = fx.cx.scope.get(&d).map(|obj| (d, obj.clone()));
                    fx.cx.partial[level].extend(obj);
                }
                Ok(((), true))
            })
        });
        let made = self.cx.partial.split_off(level).swap_remove(0);
        let vars = vars.map(|_| made);
        self.cx.file = saved;
        match outer {
            Some((g, Some(o))) => self.cx.cur_inst.insert(g, o),
            Some((g, None)) => self.cx.cur_inst.remove(&g),
            None => None,
        };
        let vars = Rc::new(vars?);
        if let Some(inst) = inst {
            self.cx.prot_inst.insert(Rc::as_ptr(&vars) as usize, inst);
        }
        Ok(Obj::Prot(vars))
    }

    /// The protected object that a name denotes, if it is one.
    fn protected(&mut self, n: &SyntaxNode) -> R<Option<Members>> {
        if !matches!(n.kind(), K::NAME | K::SELECTED_NAME) {
            return Ok(None);
        }
        let Some((d, decl)) = self.target(n) else {
            return Ok(None);
        };
        let known = self.cx.scope.get(&d).or(self.cx.global(d)).cloned();
        let obj = match known {
            Some(obj) => obj,
            None if decl.kind == DeclKind::Variable => self.package_variable(d, decl)?,
            None => return Ok(None),
        };
        Ok(match obj {
            Obj::Prot(vars) => Some(vars),
            _ => None,
        })
    }

    /// Runs `f`, which compiles a call of `head`; if that is `object.method`, with the
    /// variables of that protected object as those that the body of its type names.
    fn on_object<T>(&mut self, head: &SyntaxNode, f: impl FnOnce(&mut Self) -> R<T>) -> R<T> {
        let prefix = head
            .children()
            .next()
            .filter(|_| head.kind() == K::SELECTED_NAME);
        let vars = match prefix {
            Some(prefix) => self.protected(&prefix)?,
            None => None,
        };
        let Some(vars) = vars else {
            return f(self);
        };
        let mut saved = vec![];
        for (d, obj) in vars.iter() {
            saved.push((*d, self.cx.scope.insert(*d, obj.clone())));
            self.cx.vars.insert(*d);
        }
        let inst = self
            .cx
            .prot_inst
            .get(&(Rc::as_ptr(&vars) as usize))
            .copied();
        let outer = inst.map(|(g, i)| (g, self.cx.cur_inst.insert(g, i)));
        let first = vars.iter().find_map(|(_, obj)| match obj {
            Obj::Mem(addr, _) => Some(*addr),
            _ => None,
        });
        self.cx.objects.push(first.unwrap_or(0));
        let result = f(self);
        self.cx.objects.pop();
        match outer {
            Some((g, Some(o))) => self.cx.cur_inst.insert(g, o),
            Some((g, None)) => self.cx.cur_inst.remove(&g),
            None => None,
        };
        for (d, old) in saved {
            match old {
                Some(old) => self.cx.scope.insert(d, old),
                None => self.cx.scope.remove(&d),
            };
        }
        result
    }

    /// Whether the object that the name `n` starts from, through indexes, record elements
    /// and aliases, is a signal.
    fn names_signal(&mut self, n: &SyntaxNode) -> bool {
        let mut base = Some(n.clone());
        while let Some(b) = base.clone().filter(|b| {
            matches!(b.kind(), K::CALL_EXPR | K::PAREN_EXPR | K::SELECTED_NAME)
                && self.target(b).is_none()
        }) {
            base = b.children().next();
        }
        let Some((_, decl)) = base.and_then(|b| self.target(&b)) else {
            return false;
        };
        if decl.kind != DeclKind::Alias {
            return decl.kind.is_signal();
        }
        let named = (self.decl_node(decl, &[K::ALIAS_DECL]).ok()).and_then(|n| after(&n, K::IS_KW));
        let file = decl.file;
        named.is_some_and(|named| self.in_file(file, |fx| Ok(fx.names_signal(&named))) == Ok(true))
    }

    /// The subprograms that an alias names; anything else is itself.
    fn aliased(&self, d: DeclId) -> Vec<DeclId> {
        let alias = (self.cx.an.decl(d))
            .filter(|decl| decl.kind == DeclKind::Alias)
            .and_then(|decl| Some((decl.file, self.decl_node(decl, &[K::ALIAS_DECL]).ok()?)));
        let named = alias.and_then(|(file, node)| {
            // The name before a signature: `To_StdLogicVector[bit_vector return ...]`.
            let token = (after(&node, K::IS_KW)?.descendants_with_tokens())
                .filter_map(|e| e.into_token())
                .take_while(|t| t.kind() != K::LBRACKET)
                .filter(|t| matches!(t.kind(), K::IDENT | K::EXT_IDENT))
                .last()?;
            let r = (self.cx.ref_at).get(&(file, token.text_range().start().into()))?;
            let found = r.targets.iter().filter_map(|t| match t {
                Target::Decl(d) => Some(*d),
                _ => None,
            });
            // With a signature, `[string, boolean return integer]`: the subprograms whose
            // parameters have these type marks, by name.
            let mut marks: Vec<String> = vec![];
            let mut signed = false;
            let mut fresh = true;
            for t in (node.descendants_with_tokens()).filter_map(|e| e.into_token()) {
                match t.kind() {
                    K::LBRACKET => signed = true,
                    K::RETURN_KW | K::RBRACKET if signed => break,
                    K::COMMA if signed => fresh = true,
                    K::IDENT | K::EXT_IDENT if signed => {
                        // A selected mark, `ieee.std_logic_1164.std_logic`: its last name.
                        if !std::mem::take(&mut fresh) {
                            marks.pop();
                        }
                        marks.push(identifier_key(t.text()).to_string());
                    }
                    _ => {}
                }
            }
            let profile = |d: &DeclId| -> Option<Vec<String>> {
                let decl = self.cx.an.decl(*d)?;
                let node = self.decl_node(decl, &[K::SUBPROGRAM_BODY, K::SUBPROGRAM_DECL]);
                let spec = node.ok()?;
                let mut marks = vec![];
                for p in (spec.descendants()).filter(|c| c.kind() == K::INTERFACE_OBJECT_DECL) {
                    // Not the parameters of a subprogram declared inside this one.
                    let inner = p
                        .ancestors()
                        .filter(|a| matches!(a.kind(), K::SUBPROGRAM_BODY | K::SUBPROGRAM_DECL));
                    if inner.count() > 1 && spec.kind() == K::SUBPROGRAM_BODY {
                        continue;
                    }
                    let mark = child(&p, K::SUBTYPE_INDICATION)
                        .and_then(|i| i.children().find(|c| c.kind() != K::RESOLUTION_INDICATION))
                        .and_then(|m| last_ident(&m))?;
                    let count = child(&p, K::IDENT_LIST).iter().flat_map(idents).count();
                    marks.extend(vec![identifier_key(mark.text()).to_string(); count]);
                }
                Some(marks)
            };
            let found: Vec<DeclId> = found.collect();
            let fits: Vec<DeclId> = (found.iter().copied())
                .filter(|d| signed && profile(d).is_some_and(|p| p == marks))
                .collect();
            Some(if fits.is_empty() { found } else { fits })
        });
        let subprogram = |t: &DeclId| {
            (self.cx.an.decl(*t))
                .is_some_and(|x| matches!(x.kind, DeclKind::Function | DeclKind::Procedure))
        };
        // An enumeration literal of the same name (`Send`) is not what a call means.
        let named = named.map(|found| found.into_iter().filter(subprogram).collect::<Vec<_>>());
        named.filter(|found| !found.is_empty()).unwrap_or(vec![d])
    }

    /// Whether `f(1)` is an element of what `f` returns when called without arguments:
    /// no function of that name takes this many, and one takes none.
    /// Also when one takes them but returns an array of what is wanted: `i := f(1)`.
    fn indexes_result(&mut self, ids: &[DeclId], call: &SyntaxNode, want: Option<&Ty>) -> bool {
        let given = args(call).len();
        if given == 0 || !ids.iter().any(|d| self.takes(*d, 0)) {
            return false;
        }
        if !ids.iter().any(|d| self.takes(*d, given)) {
            return true;
        }
        let scalar = want.filter(|w| !w.composite());
        scalar.is_some_and(
            |w| matches!(self.result_ty(call), Some(Ty::Arr(a)) if a.elem == *w && a.elem != WIDE),
        )
    }

    /// Whether the function `d` can be called with `given` arguments.
    fn takes(&self, d: DeclId, given: usize) -> bool {
        let node = (self.cx.an.decl(d)).and_then(|decl| {
            self.decl_node(decl, &[K::SUBPROGRAM_BODY, K::SUBPROGRAM_DECL])
                .ok()
        });
        let Some(node) = node else {
            return false;
        };
        let params = node
            .descendants()
            .filter(|c| c.kind() == K::INTERFACE_OBJECT_DECL);
        let (mut all, mut needed) = (0, 0);
        for p in params {
            let names = child(&p, K::IDENT_LIST).iter().flat_map(idents).count();
            all += names;
            needed += if after(&p, K::COLON_EQ).is_some() {
                0
            } else {
                names
            };
        }
        (needed..=all).contains(&given)
    }

    fn call_function(
        &mut self,
        n: &SyntaxNode,
        ids: &[DeclId],
        call: Option<&SyntaxNode>,
        want: Option<&Ty>,
    ) -> R<(Ty, V)> {
        let is_fn = |d: &&DeclId| {
            self.cx
                .an
                .decl(**d)
                .is_some_and(|d| d.kind == DeclKind::Function)
        };
        // `to_slv` is an alias in the packages of ieee: the functions it names.
        let ids: Vec<DeclId> = ids.iter().flat_map(|d| self.aliased(*d)).collect();
        let (mut std, user): (Vec<DeclId>, Vec<DeclId>) = ids
            .iter()
            .filter(is_fn)
            .partition(|d| self.cx.std_name(**d).is_some());
        // Of several functions of the packages, the first that takes this many arguments.
        let given = call.map(args).unwrap_or_default().len();
        if let Some(at) = std.iter().position(|d| self.takes(*d, given)) {
            std.swap(0, at);
        }
        // With a function of the packages of the same name, the types decide.
        let elements = call.map(elements).unwrap_or_default();
        // A call in a text is one of a function that returns a string: see `msg`.
        self.cx.wanted = want.cloned().or(self.cx.wanted.take());
        match self.overload_of(n, &user, &elements, false, !std.is_empty()) {
            Ok(Some(candidate)) => {
                let result = self.expand(n, candidate)?;
                result.ok_or_else(|| {
                    format!("{}: this subprogram returns no value", self.loc_text(n))
                })
            }
            Err(e) if std.is_empty() => Err(e),
            _ => match std.first() {
                Some(d) => {
                    let view = self.view(&std);
                    let outer = std::mem::replace(&mut self.cx.vec_as, view);
                    let done =
                        self.builtin(n, self.cx.decl(*d)?, &call.map(args).unwrap_or_default());
                    self.cx.vec_as = outer;
                    done
                }
                None => self.err(n, "no function accepts these arguments"),
            },
        }
    }

    /// The body of a subprogram, and its file.
    fn body_of(&self, d: DeclId) -> R<(FileId, SyntaxNode)> {
        // Found once: a package body is searched for the specification of each.
        if let Some(found) = self.cx.bodies.borrow().get(&d) {
            return found.clone();
        }
        let found = self.find_body(d);
        self.cx.bodies.borrow_mut().insert(d, found.clone());
        found
    }

    fn find_body(&self, d: DeclId) -> R<(FileId, SyntaxNode)> {
        let decl = self.cx.decl(d)?;
        let node = self.decl_node(decl, &[K::SUBPROGRAM_BODY, K::SUBPROGRAM_DECL])?;
        if node.kind() == K::SUBPROGRAM_BODY {
            return Ok((decl.file, node));
        }
        // A declaration: the body with the same specification, later in the region or in the package body.
        let key = spec_key(&node);
        let matching = |region: &SyntaxNode| {
            region
                .children()
                .find(|c| c.kind() == K::SUBPROGRAM_BODY && spec_key(c) == key)
        };
        if let Some(body) = node.parent().as_ref().and_then(matching) {
            return Ok((decl.file, body));
        }
        // A subprogram of a protected type: its body is in the body of the type.
        if let Some(def) = node.parent().filter(|p| p.kind() == K::PROTECTED_TYPE_DEF) {
            let type_decl = def
                .parent()
                .ok_or("internal: type definition without a declaration")?;
            let (file, body) = self.protected_body(&type_decl, decl.file, d)?;
            return matching(&body)
                .map(|b| (file, b))
                .ok_or_else(|| format!("no body found for the subprogram `{}`", decl.name));
        }
        let found = (self.package_body(d)).and_then(|(file, body)| Some((file, matching(&body)?)));
        found.ok_or_else(|| format!("no body found for the subprogram `{}`", decl.name))
    }

    /// The instance of the generic package `g` that the name `n` means: the one written
    /// before it (`inst.name`), else the one whose code is being compiled, else the only
    /// one, or the only one that a `use` clause of this file, or of the file of its entity,
    /// names.
    // shortcut: vfl gives a name of an instance the declaration of the generic package,
    // not the instance it came through; ask vfl for that when two instances of one
    // package are used without their names in one file.
    fn instance_for(&mut self, n: &SyntaxNode, g: UnitId) -> R<DeclId> {
        let all = match &self.cx.instances {
            Some(all) => all.clone(),
            None => {
                let mut all = vec![];
                for (id, decl) in self.cx.an.decls() {
                    if decl.kind != DeclKind::PackageInstance {
                        continue;
                    }
                    let Ok(node) = self.decl_node(decl, &[K::PACKAGE_INSTANTIATION_DECL]) else {
                        continue;
                    };
                    let of = (node.children())
                        .find(|c| matches!(c.kind(), K::NAME | K::SELECTED_NAME))
                        .and_then(|name| idents(&name).last());
                    let saved = std::mem::replace(&mut self.cx.file, decl.file);
                    let units = of.map(|t| self.targets(&t)).unwrap_or_default();
                    self.cx.file = saved;
                    all.extend(
                        units
                            .iter()
                            .filter_map(|u| Some((id, self.cx.generic_of(*u)?))),
                    );
                }
                let all = Rc::new(all);
                self.cx.instances = Some(all.clone());
                all
            }
        };
        if let Some(inst) = Self::named_instances(self, &all, g, n).first() {
            return Ok(*inst);
        }
        if let Some(inst) = self.cx.cur_inst.get(&g) {
            return Ok(*inst);
        }
        let mut of: Vec<DeclId> = all.iter().filter(|(_, u)| *u == g).map(|x| x.0).collect();
        if of.len() > 1 {
            of = self.used_instances(&all, g, self.cx.file, n);
        }
        if of.len() > 1 {
            // Several instances are used here (scoreboards of two types): the instance that
            // the type of an object beside the name is written with, as in
            // `signal s : lib.inst.t` for `s <= f(x)` or `p(s, x)`.
            // shortcut: read from the text of the declarations, innermost call first; ask
            // vfl for the instance of a type when a design needs more.
            let objects = [
                K::SIGNAL_DECL,
                K::VARIABLE_DECL,
                K::CONSTANT_DECL,
                K::INTERFACE_OBJECT_DECL,
                K::ELEMENT_DECL,
            ];
            // The name of the type in a subtype indication.
            let mark_ident = |ind: &SyntaxNode| {
                let mark = ind
                    .children()
                    .find(|c| matches!(c.kind(), K::NAME | K::SELECTED_NAME));
                mark.as_ref().and_then(last_ident)
            };
            let mut around = n.parent();
            while let Some(node) = around {
                let tokens = node
                    .descendants_with_tokens()
                    .filter_map(|e| e.into_token());
                let names: Vec<_> = tokens.filter(|t| t.kind() == K::IDENT).collect();
                let mut found = vec![];
                // The subtype indications of the objects named, and of the record elements
                // selected from them (`rec.fifo`, one record deep), with their files.
                let mut marks: Vec<(SyntaxNode, FileId)> = vec![];
                for t in &names {
                    let mut decls = self.targets(t);
                    let mut of_record = None;
                    if decls.is_empty()
                        && let Some(prefix) = (t.parent())
                            .filter(|p| p.kind() == K::SELECTED_NAME)
                            .and_then(|p| p.children().next())
                    {
                        // An element: found in the record type of the object before it.
                        decls = (last_ident(&prefix).map(|t| self.targets(&t))).unwrap_or_default();
                        of_record = Some(identifier_key(t.text()).to_string());
                    }
                    for d in decls {
                        let Some(decl) = self.cx.an.decl(d) else {
                            continue;
                        };
                        let Ok(at) = self.decl_node(decl, &objects) else {
                            continue;
                        };
                        let Some(ind) = child(&at, K::SUBTYPE_INDICATION) else {
                            continue;
                        };
                        let Some(element) = &of_record else {
                            marks.push((ind, decl.file));
                            continue;
                        };
                        let saved = std::mem::replace(&mut self.cx.file, decl.file);
                        let types =
                            (mark_ident(&ind).map(|t| self.targets(&t))).unwrap_or_default();
                        self.cx.file = saved;
                        for ty in types.iter().filter_map(|d| self.cx.an.decl(*d)) {
                            let Ok(def) = self.decl_node(ty, &[K::TYPE_DECL]) else {
                                continue;
                            };
                            let elements =
                                def.descendants().filter(|c| c.kind() == K::ELEMENT_DECL);
                            let named = |c: &SyntaxNode| {
                                (child(c, K::IDENT_LIST).iter().flat_map(idents))
                                    .any(|id| identifier_key(id.text()) == *element)
                            };
                            let inds = elements
                                .filter(named)
                                .filter_map(|c| child(&c, K::SUBTYPE_INDICATION));
                            marks.extend(inds.map(|ind| (ind, ty.file)));
                        }
                    }
                }
                for (ind, file) in marks {
                    // The instance its type mark names, else the one its file uses.
                    let saved = std::mem::replace(&mut self.cx.file, file);
                    let mut insts = Self::named_instances(self, &all, g, &ind);
                    let generic = mark_ident(&ind).is_some_and(|t| {
                        self.targets(&t)
                            .iter()
                            .any(|d| self.cx.generic_of(*d) == Some(g))
                    });
                    self.cx.file = saved;
                    if insts.is_empty() && generic {
                        insts = self.used_instances(&all, g, file, &ind);
                    }
                    if let [inst] = insts[..] {
                        found.push(inst);
                    }
                }
                found.sort();
                found.dedup();
                if let [inst] = found[..] {
                    return Ok(inst);
                }
                // Up to the statement the name is in.
                let ends = !found.is_empty() || format!("{:?}", node.kind()).ends_with("_STMT");
                around = node.parent().filter(|_| !ends);
            }
        }
        match of[..] {
            [inst] => Ok(inst),
            [] => self.err(n, "this is of a generic package: it takes an instance of the package (`package p is new ...`)"),
            _ => self.unsupported(n, "a name that several instances of a generic package give: write it with the instance (`instance.name`)"),
        }
    }

    /// The instances of the generic package `g` that the names in `node` are.
    fn named_instances(
        fx: &Self,
        all: &[(DeclId, UnitId)],
        g: UnitId,
        node: &SyntaxNode,
    ) -> Vec<DeclId> {
        let tokens = node
            .descendants_with_tokens()
            .filter_map(|e| e.into_token());
        let mut found: Vec<DeclId> = tokens
            .filter(|t| t.kind() == K::IDENT)
            .flat_map(|t| fx.targets(&t))
            .filter(|d| all.iter().any(|(i, u)| i == d && *u == g))
            .collect();
        found.dedup();
        found
    }

    /// The instances of `g` that the use clauses of `file` name: its own, those of the
    /// entity or package that its units are of, and those of the contexts they refer to.
    /// Of `file` itself, only the clauses of the design unit that `at` is in count.
    fn used_instances(
        &mut self,
        all: &[(DeclId, UnitId)],
        g: UnitId,
        file: FileId,
        at: &SyntaxNode,
    ) -> Vec<DeclId> {
        // That unit, and the entity or package it is of when this file has it too.
        let root = self.cx.roots[file as usize].clone();
        let in_file: Vec<_> = (root.children().filter(|c| c.kind() == K::DESIGN_UNIT))
            .map(|c| c.text_range())
            .collect();
        let unit = at.ancestors().find(|a| a.kind() == K::DESIGN_UNIT);
        let index = unit.and_then(|u| in_file.iter().position(|r| *r == u.text_range()));
        let mut ranges = vec![];
        if let Some(index) = index {
            let units = self.cx.an.units();
            let me = units.iter().find(|u| u.file == file && u.index == index);
            let first = me.and_then(|me| {
                units.iter().find(|p| {
                    p.file == file
                        && Some(&p.name) == me.primary.as_ref()
                        && p.library == me.library
                })
            });
            ranges.push(in_file[index]);
            ranges.extend(first.and_then(|p| in_file.get(p.index)).copied());
        }
        let units = self.cx.an.units();
        let here = units.iter().filter(|u| u.file == file);
        let mut files = vec![file];
        for u in here.filter(|u| u.primary.is_some()) {
            let first = |p: &&vfl_sema::UnitInfo| {
                Some(&p.name) == u.primary.as_ref() && p.library == u.library
            };
            files.extend(units.iter().filter(first).map(|p| p.file));
        }
        let saved = self.cx.file;
        let (mut used, mut at, home) = (vec![], 0, file);
        while let Some(&file) = files.get(at) {
            at += 1;
            self.cx.file = file;
            let root = self.cx.roots[file as usize].clone();
            let clauses = root.descendants().filter(|c| {
                c.kind() == K::USE_CLAUSE
                    && (file != home
                        || ranges.is_empty()
                        || ranges.iter().any(|r| r.contains_range(c.text_range())))
            });
            let clauses: Vec<_> = clauses.collect();
            used.extend(
                clauses
                    .iter()
                    .flat_map(|c| Self::named_instances(self, all, g, c)),
            );
            // `context lib.c;`: the clauses of that context too.
            for c in (root.descendants()).filter(|c| c.kind() == K::CONTEXT_REFERENCE) {
                let tokens = c.descendants_with_tokens().filter_map(|e| e.into_token());
                let names = tokens.filter(|t| t.kind() == K::IDENT);
                for d in names.flat_map(|t| self.targets(&t)).collect::<Vec<_>>() {
                    let file = self.cx.an.decl(d).map(|d| d.file);
                    files.extend(file.filter(|f| !files.contains(f)));
                }
            }
        }
        self.cx.file = saved;
        used.sort();
        used.dedup();
        used
    }

    /// For a call `n` of the subprogram with this body in a generic package: the package
    /// and the instance that the call means.
    fn callee_instance(
        &mut self,
        n: &SyntaxNode,
        file: FileId,
        body: &SyntaxNode,
    ) -> R<Option<(UnitId, DeclId)>> {
        if self.cx.generic_pkgs.is_empty() {
            return Ok(None);
        }
        let unit = (body.ancestors().find(|a| a.kind() == K::DESIGN_UNIT)).map(|du| {
            let units = du.parent().into_iter().flat_map(|p| p.children());
            let units = units.filter(|s| s.kind() == K::DESIGN_UNIT);
            units
                .take_while(|s| s.text_range() != du.text_range())
                .count()
        });
        let Some(g) = unit.and_then(|at| self.cx.generic_pkgs.get(&(file, at)).copied()) else {
            return Ok(None);
        };
        // The name called, without the arguments.
        let mut head = n.clone();
        while let Some(first) = head.children().next().filter(|_| {
            !matches!(
                head.kind(),
                K::NAME | K::SELECTED_NAME | K::BINARY_EXPR | K::UNARY_EXPR
            )
        }) {
            head = first;
        }
        Ok(Some((g, self.instance_for(&head, g)?)))
    }

    /// The value of a generic of a package, for the instance being compiled.
    fn package_generic(&mut self, n: &SyntaxNode, d: DeclId, decl: &Decl) -> R<Obj> {
        let g = self
            .cx
            .generic_of(d)
            .ok_or("internal: not a generic package")?;
        let Some(inst) = self.cx.cur_inst.get(&g).copied() else {
            return self.err(n, "a generic of a package without an instance");
        };
        let map = match self.cx.inst_maps.get(&inst) {
            Some(map) => map.clone(),
            None => {
                let idecl = self.cx.decl(inst)?;
                let node = self.decl_node(idecl, &[K::PACKAGE_INSTANTIATION_DECL])?;
                let package = self.cx.unit_node(g)?;
                let pfile = self.cx.an.units()[g as usize].file;
                let name = idecl.name.clone();
                // The actuals are read where the instance is written, outside the package.
                let outer = self.cx.cur_inst.remove(&g);
                let maps =
                    self.in_file(idecl.file, |fx| fx.associate(&node, &package, pfile, &name));
                self.cx.cur_inst.extend(outer.map(|o| (g, o)));
                let map = Rc::new(maps?[0].clone());
                self.cx.inst_maps.insert(inst, map.clone());
                map
            }
        };
        let obj = match map.get(&*identifier_key(&decl.name)) {
            Some(obj) => obj.clone(),
            None => {
                let node = self.decl_node(decl, &[K::INTERFACE_OBJECT_DECL])?;
                let Some(init) = after(&node, K::COLON_EQ) else {
                    return self.err(
                        n,
                        &format!(
                            "the instance of the package gives no value to the generic `{}`",
                            decl.name
                        ),
                    );
                };
                self.in_file(decl.file, |fx| {
                    let ind = child(&node, K::SUBTYPE_INDICATION)
                        .ok_or("internal: generic without a subtype")?;
                    let ty = fx.subtype(&ind)?;
                    fx.eager(Some(&ty), &init)
                })?
            }
        };
        self.cx.set_global(d, obj.clone());
        Ok(obj)
    }

    /// The body of the package that declares `d`, and its file.
    fn package_body(&self, d: DeclId) -> Option<(FileId, SyntaxNode)> {
        let units = self.cx.an.units();
        let package = &units[d.unit as usize];
        let is_body = |u: &vfl_sema::UnitInfo| {
            u.kind == DeclKind::PackageBody
                && u.primary.as_deref() == Some(package.name.as_str())
                && u.library == package.library
        };
        let u = units.iter().position(is_body)?;
        Some((units[u].file, self.cx.unit_node(u as UnitId).ok()?))
    }

    fn compatible(&self, formal: &Ty, actual: &Ty) -> bool {
        match (formal, actual) {
            (Ty::Arr(f), Ty::Arr(a)) => {
                // Two array types of a design are two types, also with the same elements
                // (`ufixed` and `sfixed`); those of the packages go by what they are.
                let same = |c: Cls| c != Cls::Arr && c == self.cx.cls(actual);
                // Elements that are records or arrays: of one type, whatever their lengths.
                let elems = match f.elem.composite() {
                    true => self.compatible(&f.elem, &a.elem),
                    false => f.elem == a.elem,
                };
                elems && (f.base == a.base || same(self.cx.cls(formal)))
            }
            (Ty::Int(..), Ty::Int(..)) => true,
            // One record type, whatever the lengths its elements were given.
            (Ty::Rec(f), Ty::Rec(a)) => f.base == a.base,
            _ => formal == actual,
        }
    }

    /// Whether the string `n` cannot be computed as one of a known length. The code tried
    /// for it never runs: it may call a function that is still being compiled.
    fn untyped(&mut self, n: &SyntaxNode) -> bool {
        let level = std::mem::replace(&mut self.cx.scratches, usize::MAX);
        let outer = std::mem::replace(&mut self.cx.texts_only, true);
        let tried = scratch(self.cx, |fx| {
            fx.cx.scratches = level;
            Ok((fx.expr(n, None)?.0, false))
        });
        self.cx.texts_only = outer;
        self.cx.scratches = level;
        tried.is_err()
    }

    /// Whether `n` is an enumeration literal that several types have.
    fn shared_literal(&self, n: &SyntaxNode) -> bool {
        let ids = (last_ident(n).filter(|_| matches!(n.kind(), K::NAME | K::SELECTED_NAME)))
            .map(|t| self.targets(&t))
            .unwrap_or_default();
        let literal =
            |d: &DeclId| (self.cx.an.decl(*d)).is_some_and(|x| x.kind == DeclKind::EnumLiteral);
        ids.len() > 1 && ids.iter().all(literal)
    }

    /// The user subprogram among `ids` that a call denotes, if one accepts the arguments.
    fn overload(
        &mut self,
        n: &SyntaxNode,
        ids: &[DeclId],
        elements: &[SyntaxNode],
    ) -> R<Option<Candidate>> {
        self.overload_of(n, ids, elements, false, false)
    }

    /// `operands`: the elements are the operands of an operator, not associations, and
    /// the predefined operator is the choice when no profile fits their types.
    fn overload_of(
        &mut self,
        n: &SyntaxNode,
        ids: &[DeclId],
        elements: &[SyntaxNode],
        operands: bool,
        strict: bool,
    ) -> R<Option<Candidate>> {
        let wanted = self.cx.wanted.take();
        let wanted_elem = self.cx.wanted_elem.take();
        let mut bodies: Vec<(FileId, SyntaxNode)> = vec![];
        let mut missing = None;
        for d in ids.iter().flat_map(|d| self.aliased(*d)) {
            match self.body_of(d) {
                Ok(b)
                    if bodies
                        .iter()
                        .any(|x| x.0 == b.0 && x.1.text_range() == b.1.text_range()) => {}
                Ok(b) => bodies.push(b),
                Err(e) => missing = Some(e),
            }
        }
        let formals_of = |body: &SyntaxNode| -> Vec<Formal> {
            let decls = body.children().next().into_iter().flat_map(|spec| {
                spec.descendants()
                    .filter(|d| d.kind() == K::INTERFACE_OBJECT_DECL)
            });
            decls
                .flat_map(|d| {
                    child(&d, K::IDENT_LIST)
                        .iter()
                        .flat_map(idents)
                        .map(|id| (id, d.clone()))
                        .collect::<Vec<_>>()
                })
                .collect()
        };
        // The actual of each formal; `None` if the call does not fit the profile.
        let associate = |formals: &[Formal]| -> Option<Vec<Option<SyntaxNode>>> {
            let mut actuals = vec![None; formals.len()];
            for (i, e) in elements.iter().enumerate() {
                let pos = match !operands && has(e, K::ARROW) {
                    true => {
                        let formal = e.children().next()?;
                        // `p(1) => a, p.low => b`: the association itself stands for the
                        // parts of `p`, see `parts_in`.
                        let whole = formal.kind() == K::NAME;
                        let name = match whole {
                            true => formal.text().to_string(),
                            false => formal.first_token()?.text().to_string(),
                        };
                        let named = |name: &str| {
                            let name = identifier_key(name);
                            formals
                                .iter()
                                .position(|f| identifier_key(f.0.text()) == name)
                        };
                        // `to_real(p) => a`: a conversion of the formal `p`.
                        let converted = || match &args(&formal)[..] {
                            [of] if formal.kind() == K::CALL_EXPR && of.kind() == K::NAME => {
                                named(&of.text().to_string())
                            }
                            _ => None,
                        };
                        let pos = named(&name).or_else(converted)?;
                        if !whole {
                            actuals.get_mut(pos)?.get_or_insert(e.clone());
                            continue;
                        }
                        pos
                    }
                    false => i,
                };
                *actuals.get_mut(pos)? = if operands {
                    Some(e.clone())
                } else if has(e, K::OPEN_KW) {
                    None
                } else {
                    Some(e.children().last()?)
                };
            }
            (formals.iter().zip(&actuals))
                .all(|(f, a)| a.is_some() || has(&f.1, K::COLON_EQ))
                .then_some(actuals)
        };
        let mut candidates = vec![];
        for (file, body) in bodies {
            let formals = formals_of(&body);
            let Some(actuals) = associate(&formals) else {
                continue;
            };
            let mut types = vec![];
            // The types of the parameters are those of the instance, in a generic package.
            // shortcut: an overload of a generic package whose instance the call does not
            // tell is left out when others are there; needs vfl to say the instance.
            let inst = match self.callee_instance(n, file, &body) {
                Ok(inst) => inst,
                Err(e) => {
                    missing = Some(e);
                    continue;
                }
            };
            let outer = inst.map(|(g, inst)| (g, self.cx.cur_inst.insert(g, inst)));
            for (_, decl) in &formals {
                let ind = child(decl, K::SUBTYPE_INDICATION)
                    .ok_or("internal: parameter without a subtype")?;
                types.push(self.in_file(file, |fx| fx.subtype(&ind)));
            }
            match outer {
                Some((g, Some(o))) => self.cx.cur_inst.insert(g, o),
                Some((g, None)) => self.cx.cur_inst.remove(&g),
                None => None,
            };
            let types = types.into_iter().collect::<R<Vec<Ty>>>()?;
            candidates.push((file, body, formals, actuals, types));
        }
        if candidates.len() > 1 || operands || strict {
            // Overloads: keep those whose parameter types accept the actuals that have a type of their own.
            let mut fits = vec![];
            // The type of each actual, found once for all the candidates.
            let mut typed: HashMap<vfl_syntax::TextRange, R<Ty>> = HashMap::new();
            for (_, _, _, actuals, types) in &candidates {
                let mut ok = true;
                for (a, fty) in actuals.iter().zip(types) {
                    if let Some(a) = a.as_ref().filter(|a| operands && needs_ctx(a)) {
                        // A literal or an aggregate: it must be one of the parameter's type.
                        let typed = self.type_of(a, Some(fty));
                        ok &= typed.is_ok_and(|aty| self.compatible(fty, &aty));
                    } else if let Some(kind) = (a.as_ref())
                        .filter(|a| a.kind() == K::LITERAL)
                        .and_then(|a| tokens(a).next().map(|t| t.kind()))
                        .filter(|k| {
                            let texts = [K::STRING_LITERAL, K::BIT_STRING_LITERAL, K::CHAR_LITERAL];
                            texts.contains(k)
                        })
                    {
                        // A string is an array of characters of some kind, a character is
                        // one of them: never a record or a number.
                        ok &= match kind {
                            K::CHAR_LITERAL => matches!(fty, Ty::Enum(..)),
                            _ => matches!(fty.arr().map(|a| &a.elem), Some(Ty::Enum(..))),
                        };
                    } else if let Some(a) = a.as_ref().filter(|a| self.shared_literal(a)) {
                        // `true` of two enumerations: the one of the parameter's type, if any.
                        let typed = self.type_of(a, Some(fty));
                        ok &= typed.is_ok_and(|aty| self.compatible(fty, &aty));
                    } else if let Some(a) = a.as_ref().filter(|a| !needs_ctx(a)) {
                        if self.dynamic_text(a) {
                            ok &= self.cx.cls(fty) == Cls::Str;
                            continue;
                        }
                        let found = typed.entry(a.text_range());
                        let aty = found.or_insert_with(|| self.type_of(a, None)).clone();
                        // `x"00" + 1` has no type without its context: it fits any formal
                        // as far as this choice goes, and is checked when it is passed.
                        if let Ok(aty) = aty {
                            ok &= self.compatible(fty, &aty);
                        }
                    }
                }
                fits.push(ok);
            }
            let mut fits = fits.into_iter();
            candidates.retain(|_| fits.next().unwrap());
        }
        // The same profile declared twice around the call, like a method of a protected type
        // and a subprogram of its package: the innermost one hides the others.
        if candidates.len() > 1 && candidates.iter().all(|c| c.4 == candidates[0].4) {
            let (file, at) = (self.cx.file, n.text_range());
            let region = |c: &Candidate| {
                let r = c.1.parent().filter(|_| c.0 == file)?.text_range();
                r.contains_range(at).then_some(r.len())
            };
            if let Some(inner) = (0..candidates.len())
                .filter_map(|i| Some((region(&candidates[i])?, i)))
                .min()
            {
                candidates = vec![candidates.swap_remove(inner.1)];
            }
        }
        // Functions that differ by their result only: the one of the type the context wants.
        if let (true, Some(w)) = (candidates.len() > 1, &wanted) {
            let mut fits = vec![];
            for c in &candidates {
                let ty = self.returned(n, c.0, &c.1);
                fits.push(ty.is_some_and(|ty| self.compatible(w, &ty)));
            }
            if fits.iter().filter(|f| **f).count() == 1 {
                let mut fits = fits.into_iter();
                candidates.retain(|_| fits.next().unwrap());
            }
        }
        // `(a, b) := f(x)`: the function that returns an array of what the targets are.
        if let (true, Some(e)) = (candidates.len() > 1, &wanted_elem) {
            let mut fits = vec![];
            for c in &candidates {
                let ty = self.returned(n, c.0, &c.1);
                fits.push(matches!(ty, Some(Ty::Arr(a)) if self.compatible(e, &a.elem)));
            }
            if fits.iter().filter(|f| **f).count() == 1 {
                let mut fits = fits.into_iter();
                candidates.retain(|_| fits.next().unwrap());
            }
        }
        if candidates.len() > 1 {
            return self.unsupported(
                n,
                "this call: several overloads accept it, telling them apart by the result type",
            );
        }
        match (candidates.pop(), missing) {
            (None, Some(e)) => Err(format!("{}: {e}", self.loc_text(n))),
            (candidate, _) => Ok(candidate),
        }
    }

    /// `to(v)`: a value converted to a closely related type, and checked against its
    /// range. `value` is the expression converted, when there is one.
    fn convert(
        &mut self,
        n: &SyntaxNode,
        to: Ty,
        from: &Ty,
        v: V,
        value: Option<&SyntaxNode>,
    ) -> R<(Ty, V)> {
        match (&to, from) {
            (Ty::Arr(t), Ty::Arr(f)) if t.elem == f.elem => Ok((t.like(f), v)),
            (Ty::Int(..), Ty::Int(..)) => {
                self.in_range(&to, value, from, v);
                Ok((to, v))
            }
            (Ty::Time(..), Ty::Time(..)) => Ok((to, v)),
            (Ty::Real(..), Ty::Int(..)) => Ok((to, self.real(rt::R_FROM_INT, v, V::K(0)))),
            (Ty::Int(..), Ty::Real(..)) => {
                let v = self.real(rt::R_TO_INT, v, V::K(0));
                self.in_range(&to, None, &WIDE, v);
                Ok((to, v))
            }
            _ if to == *from => Ok((to, v)),
            _ => self.unsupported(n, "this type conversion"),
        }
    }

    /// Expands a call of a user subprogram in place: binds the parameters,
    /// then compiles the body here. A function's result is returned.
    fn expand(&mut self, n: &SyntaxNode, c: Candidate) -> R<Option<(Ty, V)>> {
        let parts = self.parts_in(&c)?;
        let done = self.expand_whole(n, c);
        for (at, ..) in &parts {
            self.cx.parts.remove(at);
        }
        let done = done?;
        for (_, addr, off, ty, actual, conversion) in parts.into_iter().filter(|p| p.3.is_some()) {
            // `p => f(a)`, on the way back: `a` is the variable.
            let head = actual.children().next().and_then(|h| last_ident(&h));
            let converts = head.map(|t| self.targets(&t)).is_some_and(|ids| {
                let kind = |d: &DeclId| self.cx.an.decl(*d).map(|x| x.kind);
                let callable = [DeclKind::Function, DeclKind::Type, DeclKind::Subtype];
                !ids.is_empty()
                    && ids
                        .iter()
                        .all(|d| kind(d).is_some_and(|k| callable.contains(&k)))
            });
            let actual = match &args(&actual)[..] {
                [inner] if actual.kind() == K::CALL_EXPR && converts => inner.clone(),
                _ => actual,
            };
            let (ty, p) = (ty.unwrap(), self.place(&actual)?);
            if p.sig.is_some() || p.konst.is_some() {
                return self.err(&actual, "this part of a parameter needs a variable");
            }
            if let Some(formal) = conversion {
                // `f(p) => a`: `a` takes `f` of what the procedure left in `p`.
                let head = formal.children().next();
                let mark = head
                    .as_ref()
                    .and_then(|h| self.target(h))
                    .filter(|(_, decl)| matches!(decl.kind, DeclKind::Type | DeclKind::Subtype));
                if let (Some(h), Some((d, _))) = (&head, mark) {
                    // `real(p) => a`: a conversion to a type.
                    let to = self.mark_at(h, d)?;
                    let from = V::K((addr + off as usize) as i64);
                    let v = match ty.composite() {
                        true => from,
                        false => self.load_at(from, &ty),
                    };
                    let (t, v) = self.convert(&formal, to, &ty, v, None)?;
                    self.same_size(&actual, &p.ty, &t)?;
                    self.store(p.addr, 0, &p.ty, v);
                    continue;
                }
                let head = head.and_then(|h| last_ident(&h));
                let ids = head.map(|t| self.targets(&t)).unwrap_or_default();
                self.passed = Some(Obj::Mem(addr, ty));
                let found = self.overload(&formal, &ids, std::slice::from_ref(&formal));
                let value = match found {
                    Ok(Some(c)) => self.expand(&formal, c),
                    _ => self.unsupported(&formal, "this conversion of a formal"),
                };
                self.passed = None;
                let Some((t, v)) = value? else {
                    return self.err(&formal, "a conversion returns a value");
                };
                self.same_size(&actual, &p.ty, &t)?;
                self.store(p.addr, 0, &p.ty, v);
                continue;
            }
            // A composite value is its address.
            let from = V::K((addr + off as usize) as i64);
            let v = match ty.composite() {
                true => from,
                false => self.load_at(from, &ty),
            };
            self.store(p.addr, 0, &ty, v);
        }
        Ok(done)
    }

    /// `p(1) => a, p(2) => b`: a formal whose parts are given one by one is a variable of
    /// this call site, filled here from the actuals. Returns, for each part, the
    /// association that stands for the formal, the variable, and where and what to give
    /// back to the actual after the call (a type for `out` and `inout` only).
    /// shortcut: variables and constants of a size known when compiled; not signals.
    #[allow(clippy::type_complexity)]
    fn parts_in(
        &mut self,
        c: &Candidate,
    ) -> R<
        Vec<(
            vfl_syntax::TextRange,
            usize,
            u32,
            Option<Ty>,
            SyntaxNode,
            Option<SyntaxNode>,
        )>,
    > {
        let mut parts = vec![];
        for (((id, decl), first), fty) in c.2.iter().zip(&c.3).zip(&c.4) {
            let Some(first) = first.as_ref().filter(|a| part_of_formal(a)) else {
                continue;
            };
            let at = first.text_range();
            if self.cx.parts.contains_key(&at) {
                continue;
            }
            if has(decl, K::SIGNAL_KW) || !fty.constrained() || fty.dynamic() {
                return self.unsupported(first, "this formal given part by part");
            }
            let addr = self.cx.k.alloc(fty.size().max(1) as usize) as usize;
            self.cx.parts.insert(at, addr);
            let key = identifier_key(id.text()).to_string();
            let list = first
                .parent()
                .ok_or("internal: association without a list")?;
            for e in list.children().filter(part_of_formal) {
                let (Some(formal), Some(actual)) = (e.children().next(), e.children().last())
                else {
                    continue;
                };
                let named = |n: &SyntaxNode| {
                    (n.first_token()).is_some_and(|t| *identifier_key(t.text()) == *key)
                };
                // A part of the formal, or a conversion of the whole of it.
                let of = args(&formal).into_iter().next().filter(|_| !named(&formal));
                if !named(of.as_ref().unwrap_or(&formal)) {
                    continue;
                }
                let (off, ty) = match of {
                    Some(_) => (0, fty.clone()),
                    None => self.part(fty, &formal)?,
                };
                if !has(decl, K::OUT_KW) {
                    let (t, v) = self.expr(&actual, Some(&ty))?;
                    self.same_size(&actual, &ty, &t)?;
                    self.store(V::K(addr as i64), off as i64, &ty, v);
                }
                let back = (has(decl, K::OUT_KW) || has(decl, K::INOUT_KW)).then_some(ty);
                let conversion = of.map(|_| formal);
                parts.push((at, addr, off, back, actual, conversion));
            }
        }
        Ok(parts)
    }

    /// Where the part `formal` (`p.low`, `p(1, 2)`, `p(1)(2)`) of a value of type `ty`
    /// lies in it, and its type.
    fn part(&mut self, ty: &Ty, formal: &SyntaxNode) -> R<(u32, Ty)> {
        let Some(prefix) = formal
            .children()
            .next()
            .filter(|_| formal.kind() != K::NAME)
        else {
            return Ok((0, ty.clone()));
        };
        let (mut off, mut ty) = self.part(ty, &prefix)?;
        match (formal.kind(), &ty) {
            (K::SELECTED_NAME, Ty::Rec(r)) => {
                let key = last_ident(formal).map(|t| identifier_key(t.text()).to_string());
                let field = r.fields.iter().find(|f| Some(f.0.to_string()) == key);
                let Some(field) = field else {
                    return self.err(formal, "no such element");
                };
                Ok((off + field.1, field.2.clone()))
            }
            (K::CALL_EXPR, Ty::Arr(_)) => {
                for index in args(formal) {
                    let Some(a) = ty.arr().cloned() else {
                        return self.err(formal, "too many indexes");
                    };
                    let i = self.kint(&index)?;
                    let pos = if a.down { a.left - i } else { i - a.left };
                    if pos < 0 || pos >= a.len as i64 {
                        return self.err(&index, "index out of range");
                    }
                    off += pos as u32 * a.elem.size();
                    ty = a.elem.clone();
                }
                Ok((off, ty))
            }
            _ => self.unsupported(formal, "this formal"),
        }
    }

    fn expand_whole(
        &mut self,
        n: &SyntaxNode,
        (file, body, formals, actuals, types): Candidate,
    ) -> R<Option<(Ty, V)>> {
        if self.frames.len() > 64 {
            return self.err(n, "subprogram calls nested too deep");
        }
        // A subprogram of a generic package: compiled for the instance the call means.
        if let Some((g, inst)) = self.callee_instance(n, file, &body)?
            && self.cx.cur_inst.get(&g) != Some(&inst)
        {
            let outer = self.cx.cur_inst.insert(g, inst);
            let done = self.expand_whole(n, (file, body, formals, actuals, types));
            match outer {
                Some(o) => self.cx.cur_inst.insert(g, o),
                None => self.cx.cur_inst.remove(&g),
            };
            return done;
        }

        let mut bound = vec![];
        for (((id, decl), actual), fty) in formals.iter().zip(actuals).zip(&types) {
            let fits = |fx: &mut Self, at: &SyntaxNode, ty: &Ty| match fty.constrained()
                && !ty.dynamic()
                && !fty.dynamic()
                && fty.size() != ty.size()
                || fty.composite() != ty.composite()
            {
                true => fx.err(
                    at,
                    &format!("the value does not fit the parameter `{}`", id.text()),
                ),
                false if fty.constrained() => {
                    fx.same_size(at, fty, ty)?;
                    Ok(fty.clone())
                }
                false => Ok(ty.clone()),
            };
            let mut aliased = false;
            let obj = match actual {
                _ if self.passed.is_some() => self.passed.take().unwrap(),
                None => {
                    let init = after(decl, K::COLON_EQ).ok_or("internal: no default")?;
                    self.in_file(file, |fx| fx.constant_inline(Some(fty), &init))?
                }
                // Given part by part: the variable that `parts_in` filled.
                Some(a) if self.cx.parts.contains_key(&a.text_range()) => {
                    Obj::Mem(self.cx.parts[&a.text_range()], fty.clone())
                }
                // A protected object is passed as itself.
                Some(a) if matches!(fty, Ty::Prot(_)) => match self.protected(&a)? {
                    Some(vars) => Obj::Prot(vars),
                    None => return self.err(&a, "expected an object of a protected type"),
                },
                Some(a) if has(decl, K::SIGNAL_KW) => {
                    let p = self.place(&a)?;
                    let (Some(net), V::K(off)) = (p.sig, p.noff) else {
                        return self.err(
                            &a,
                            "a signal parameter needs a signal, not indexed by a signal",
                        );
                    };
                    Obj::Sig {
                        net,
                        off: off as u32,
                        ty: fits(self, &a, &p.ty)?,
                    }
                }
                Some(a) if has(decl, K::OUT_KW) || has(decl, K::INOUT_KW) => {
                    let p = self.place(&a)?;
                    if p.sig.is_some() || p.konst.is_some() {
                        return self.err(
                            &a,
                            &format!("the parameter `{}` needs a variable", id.text()),
                        );
                    }
                    // shortcut: an address computed by the code does not survive a wait inside the
                    // procedure; copy in and out when a procedure that waits takes an indexed variable.
                    Obj::At(p.addr, fits(self, &a, &p.ty)?)
                }
                // Only when the actual cannot be computed as a string of a known length.
                Some(a)
                    if self.cx.cls(fty) == Cls::Str
                        && !fty.constrained()
                        && self.dynamic_text(&a)
                        && self.untyped(&a) =>
                {
                    // A subprogram that calls itself gets the text as a value.
                    if (self.frames.iter()).any(|f| f.file == file && f.body == body.text_range()) {
                        let (ty, v) = self.text_value(&a)?;
                        let d = self.in_file(file, |fx| fx.decl_at(id))?;
                        bound.push((d, Obj::At(v, ty), false));
                        continue;
                    }
                    // shortcut: the text is built where the parameter is used, and only a message or a
                    // `write` can use it; a variable changed in between shows its new value. Needs dynamic strings.
                    let d = self.in_file(file, |fx| fx.decl_at(id))?;
                    // What an earlier call gave the parameter is not this text.
                    self.cx.scope.remove(&d);
                    self.cx.texts.insert(d, (self.cx.file, a));
                    continue;
                }
                Some(a) => {
                    // What depends on nothing the simulation computes is known now, as
                    // `log2ceil(Width_g)`: the parameter can then size what the body declares.
                    let known = match !fty.composite() && a.children().next().is_some() {
                        true => self.fixed(Some(fty), &a),
                        false => None,
                    };
                    let (t, v) = match known {
                        Some(Obj::Const(k, t)) => (t, V::K(k)),
                        _ => self.expr(&a, Some(fty))?,
                    };
                    self.in_range(fty, Some(&a), &t, v);
                    let ty = fits(self, &a, &t)?;
                    // A constant in memory never changes: the parameter can be the constant itself.
                    let constant = match (self.target(&a).filter(|_| a.kind() == K::NAME), v) {
                        (Some((d, _)), V::K(addr))
                            if ty.composite() && !self.cx.vars.contains(&d) =>
                        {
                            matches!(
                                self.cx.scope.get(&d).or(self.cx.global(d)),
                                Some(Obj::Mem(..))
                            )
                            .then_some(addr as usize)
                        }
                        _ => None,
                    };
                    match v {
                        _ if constant.is_some() => {
                            aliased = true;
                            Obj::Mem(constant.unwrap(), ty)
                        }
                        V::K(k) if !ty.composite() => Obj::Const(k, ty),
                        // In a procedure that may wait, the copy must last longer than the
                        // statement: memory of this call site, as large as the largest value.
                        _ if ty.dynamic() && may_wait(&body) => {
                            let bytes = self.size_v(&ty);
                            let cell = self.cx.k.alloc(16) as usize;
                            let args = [V::K(cell as i64), bytes];
                            let addr = self.call(rt::rt_keep as *const () as usize, &args);
                            self.store(addr, 0, &ty, v);
                            Obj::Via(cell, ty)
                        }
                        _ if ty.dynamic() => {
                            let bytes = self.size_v(&ty);
                            let addr = self.temp_v(bytes);
                            self.store(addr, 0, &ty, v);
                            Obj::At(addr, ty)
                        }
                        _ => {
                            // A copy: the parameter keeps its value whatever happens to the actual.
                            let addr = self.cx.k.alloc(ty.size() as usize) as usize;
                            self.store(V::K(addr as i64), 0, &ty, v);
                            Obj::Mem(addr, ty)
                        }
                    }
                }
            };
            let variable = matches!(obj, Obj::Mem(..)) && !aliased;
            bound.push((self.in_file(file, |fx| fx.decl_at(id))?, obj, variable));
        }
        // A subprogram that calls itself is expanded in itself as long as elaboration knows
        // something new of the parameters at each level (a shorter vector, another constant):
        // the `if` that ends the recursion is then decided now.
        let facts: Vec<(Option<Ty>, Option<i64>)> = bound
            .iter()
            .map(|(_, obj, _)| match obj {
                Obj::Const(k, ty) => (Some(ty.clone()), Some(*k)),
                Obj::Mem(_, ty) | Obj::At(_, ty) | Obj::Via(_, ty) | Obj::Sig { ty, .. } => {
                    (Some(ty.clone()).filter(|t| !t.dynamic()), None)
                }
                Obj::Prot(_) => (None, None),
            })
            .collect();
        // Something new at each level, without end (a longer prefix, a count that grows):
        // what changes is then a value of the simulation, and the code ends the recursion.
        // The levels: the functions being compiled for this body around this one, then the
        // calls expanded in this one.
        let around = (self.cx.apart.iter())
            .filter(|a| a.pending.is_some() && a.key.1 == file && a.key.2 == body.text_range())
            .map(|a| &a.facts);
        let here = (self.frames.iter())
            .filter(|f| f.file == file && f.body == body.text_range())
            .map(|f| &f.facts);
        let levels: Vec<&Vec<(Option<Ty>, Option<i64>)>> = around.chain(here).collect();
        let mut facts = facts;
        if let (true, Some(last)) = (levels.len() >= RUNAWAY, levels.last()) {
            for (fact, old) in facts.iter_mut().zip(last.iter()) {
                if fact != old {
                    let scalar = fact.0.take().filter(|t| !t.composite());
                    *fact = (scalar, None);
                }
            }
        }
        let large = self.b.func.dfg.num_insts() > BUDGET;
        let plain = large && self.plain_result(file, &body);
        let mut inside = self
            .frames
            .iter()
            .filter(|f| f.file == file && f.body == body.text_range())
            .peekable();
        let again = inside.peek().is_some();
        // Nothing new: the code decides how deep the calls go. The subprogram is then
        // compiled apart, and called.
        let key = (self.proc, file, body.text_range());
        let level = self.cx.scratches;
        // A value tried at elaboration that needs a subprogram still being compiled around
        // the trial: only the simulation can compute it.
        let around = |a: &Apart| a.key == key && a.pending.is_some_and(|p| p != level);
        if self.cx.probe.is_some() && self.cx.apart.iter().any(around) {
            return Err("not known at elaboration".into());
        }
        // The protected object and the instances of generic packages that the body's
        // names stand for: the code compiled apart is theirs alone.
        let mut insts: Vec<(UnitId, DeclId)> =
            self.cx.cur_inst.iter().map(|(g, i)| (*g, *i)).collect();
        insts.sort();
        let owner = (self.cx.objects.last().copied().unwrap_or(0), insts);
        let apart = (self.cx.apart.iter()).position(|a| {
            a.key == key
                && a.facts == facts
                && a.owner == owner
                && a.pending.is_none_or(|p| p == level)
        });
        // A process that grows without end, each call expanded in the one before, takes
        // minutes to compile: past a size, a call is one of a function, when it can be.
        let heavy = plain && !self.cx.inline.contains(&(key, owner.clone()));
        let recursive = inside.any(|f| f.facts == facts);
        // A procedure that may wait and was given a value by its address in memory is
        // expanded here: one compiled apart cannot wait.
        let kept = bound.iter().any(|b| matches!(b.1, Obj::Via(..)));
        if recursive {
            for b in &mut bound {
                if let Obj::Via(cell, ty) = &b.1 {
                    let addr = self.load_at(V::K(*cell as i64), &WORD);
                    b.1 = Obj::At(addr, ty.clone());
                }
            }
        }
        if recursive || (apart.is_some() || heavy) && !kept {
            let made = match apart {
                Some(i) => Ok(self.cx.apart[i].clone()),
                // shortcut: a text of run-time length bound by name has no value to pass.
                None if formals.len() != bound.len() => self.unsupported(
                    n,
                    "a text of run-time length given to a recursive subprogram",
                ),
                None => self.apart(n, key, facts.clone(), &bound, &body, &owner),
            };
            match made {
                Ok(apart) => return self.call_apart(&apart, bound),
                // What a function cannot do (wait, take a signal) is expanded as before.
                Err(_) if heavy && !recursive => {
                    self.cx.inline.insert((key, owner));
                }
                Err(e) => return Err(e),
            }
        }
        // The names of the body stand for this call's objects until it ends.
        let outer = again.then(|| {
            (
                self.cx.scope.clone(),
                self.cx.vars.clone(),
                self.cx.texts.clone(),
            )
        });
        let scope = sub_name(&body);
        // An `out` or `inout` actual whose address the code computes (`v(i)`): the address
        // does not survive a wait in the procedure, so the procedure works on a copy, given
        // back when it ends to the address kept in memory.
        let waits = may_wait(&body);
        let mut copies = vec![];
        for (d, obj, variable) in bound {
            let (obj, variable) = match obj {
                Obj::At(addr @ V::S(_), ty) if waits && !ty.dynamic() => {
                    let size = ty.size().max(1) as usize;
                    let (cell, copy) = (self.cx.k.alloc(8) as i64, self.cx.k.alloc(size));
                    self.store(V::K(cell), 0, &WORD, addr);
                    let args = [V::K(copy as i64), addr, V::K(size as i64)];
                    self.copy(args[0], args[1], args[2]);
                    copies.push((cell, args[0], args[2]));
                    (Obj::Mem(copy as usize, ty), true)
                }
                // Of a size that the code computes (a slice): its address kept in memory.
                Obj::At(addr @ V::S(_), ty) if waits => {
                    let cell = self.cx.k.alloc(8) as usize;
                    self.store(V::K(cell as i64), 0, &WORD, addr);
                    (Obj::Via(cell, ty), variable)
                }
                obj => (obj, variable),
            };
            self.cx.texts.remove(&d);
            if let (true, Some(decl)) = (self.cx.k.debug, self.cx.an.decl(d)) {
                self.local(&scope, decl.name.to_string(), &obj)?;
            }
            self.cx.define(d, obj, variable);
        }

        let spec = body
            .children()
            .next()
            .ok_or("internal: body without specification")?;
        let ret = match after(&spec, K::RETURN_KW) {
            Some(mark) => Some(self.in_file(file, |fx| fx.prefix_ty(&mark))?),
            None => None,
        };
        let exit = self.b.create_block();
        let text = self.text_call.take_if(|r| *r == n.text_range()).is_some();
        self.frames.push(Frame {
            name: sub_name(&body),
            call: self.loc as u32,
            file,
            body: body.text_range(),
            exit,
            ret,
            result: None,
            varying: None,
            facts,
            text,
        });
        self.chain_id = None;
        let (loops, loc) = (std::mem::take(&mut self.loops), self.loc);
        let dead = std::mem::take(&mut self.dead);
        self.deeper(1);
        let compiled = self.in_file(file, |fx| fx.body(&body));
        (self.loops, self.loc, self.dead) = (loops, loc, dead);
        let frame = self.frames.pop().unwrap();
        self.chain_id = None;
        if let Some((scope, vars, texts)) = outer {
            (self.cx.scope, self.cx.vars, self.cx.texts) = (scope, vars, texts);
        }
        compiled.map_err(|e| format!("{e}\n  called from {}", self.loc_text(n)))?;
        self.jump_to_new(exit);
        for (cell, copy, size) in copies {
            let addr = self.load_at(V::K(cell), &WORD);
            self.copy(addr, copy, size);
        }
        self.deeper(-1);
        if spec.kind() != K::FUNCTION_SPEC {
            return Ok(None);
        }
        if frame.text {
            // The result is in the message buffer; this value is never looked at.
            return Ok(Some((WORD, V::K(0))));
        }
        let Some((addr, ty)) = frame.result else {
            return self.err(n, "the function has no return statement with a value");
        };
        if let (Some((pointer, slot)), Some(a)) = (frame.varying, ty.arr()) {
            let args =
                [pointer, addr, a.left as usize, a.len as usize, slot].map(|x| V::K(x as i64));
            let v = self.call(rt::rt_result as *const () as usize, &args);
            let ty = Ty::Arr(Rc::new(Arr {
                dynamic: slot,
                left: 0,
                len: 0,
                base: a.base,
                elem: a.elem.clone(),
                down: a.down,
            }));
            return Ok(Some((ty, v)));
        }
        let v = match &ty {
            // Reached by a pointer.
            Ty::Arr(a) if a.dynamic != 0 => self.load_at(V::K(addr as i64), &WORD),
            _ if ty.composite() => V::K(addr as i64),
            _ => self.load_at(V::K(addr as i64), &ty),
        };
        Ok(Some((ty, v)))
    }

    /// The declarations and the statements of a subprogram body.
    fn body(&mut self, body: &SyntaxNode) -> R<()> {
        let mut statements = false;
        for el in body.children_with_tokens() {
            match el.as_node() {
                None => statements |= el.kind() == K::BEGIN_KW,
                Some(c) if matches!(c.kind(), K::FUNCTION_SPEC | K::PROCEDURE_SPEC | K::LABEL) => {}
                Some(c) if statements => self.stmt(c)?,
                Some(c) => self.decl(c)?,
            }
        }
        Ok(())
    }

    /// Whether a function compiled apart gives the same result type as one expanded in
    /// place: a procedure, a scalar, a string or an array of declared bounds.
    // shortcut: an array of any bounds comes back from a function with the direction of
    // its type, not of the value; carry the direction with the bounds to lift this.
    fn plain_result(&mut self, file: FileId, body: &SyntaxNode) -> bool {
        let mark = body
            .children()
            .next()
            .and_then(|spec| after(&spec, K::RETURN_KW));
        let Some(mark) = mark else {
            return true;
        };
        match self.in_file(file, |fx| fx.prefix_ty(&mark)) {
            Ok(Ty::Arr(a)) => {
                a.base == self.cx.string || (a.len != UNCONSTRAINED && a.dynamic == 0)
            }
            Ok(_) => true,
            Err(_) => false,
        }
    }

    /// Compiles a subprogram as a function of its own. `bound` gives what the call that
    /// asks for it knows of the parameters; their values come in memory at each call.
    fn apart(
        &mut self,
        n: &SyntaxNode,
        key: (u32, FileId, vfl_syntax::TextRange),
        facts: Vec<(Option<Ty>, Option<i64>)>,
        bound: &[(DeclId, Obj, bool)],
        body: &SyntaxNode,
        owner: &Owner,
    ) -> R<Apart> {
        let file = key.1;
        let mut slots = vec![];
        let mut objs = vec![];
        // The arrays whose length each call gives: where their address comes, and their type.
        let mut late = vec![];
        for ((d, obj, _), fact) in bound.iter().zip(&facts) {
            let (slot, obj) = match obj {
                Obj::Const(..) if fact.1.is_some() => (None, obj.clone()),
                // A value that changes from call to call.
                Obj::Const(_, ty) => {
                    let at = self.cx.k.alloc(8) as usize;
                    (Some((at, ty.clone(), false)), Obj::Mem(at, ty.clone()))
                }
                Obj::Mem(_, ty) | Obj::At(_, ty) if !ty.dynamic() && fact.0.is_some() => {
                    let at = self.cx.k.alloc(ty.size() as usize) as usize;
                    let out = matches!(obj, Obj::At(..));
                    (Some((at, ty.clone(), out)), Obj::Mem(at, ty.clone()))
                }
                // An array of any length: its address and its bounds come at each call.
                Obj::Mem(_, Ty::Arr(a)) | Obj::At(_, Ty::Arr(a)) => {
                    let at = self.cx.k.alloc(8) as usize;
                    let ty = Ty::Arr(Rc::new(Arr {
                        left: 0,
                        len: 0,
                        dynamic: self.cx.k.alloc(16) as usize,
                        ..(**a).clone()
                    }));
                    late.push((*d, at, ty.clone()));
                    slots.push(Some((at, ty, false)));
                    continue;
                }
                // shortcut: no signals; pass them to the function when a design recurses on them.
                _ => {
                    return self.unsupported(n, "a signal given to a recursive subprogram");
                }
            };
            slots.push(slot);
            objs.push((*d, obj));
        }
        let spec = body
            .children()
            .next()
            .ok_or("internal: body without specification")?;
        let ret = match after(&spec, K::RETURN_KW) {
            Some(mark) => Some(self.in_file(file, |fx| fx.prefix_ty(&mark))?),
            None => None,
        };
        let result = ret.clone().map(|t| match t.arr() {
            // An array of any length: reached by a pointer, with bounds of its own.
            Some(a) if !t.constrained() || t.dynamic() => {
                let ty = Ty::Arr(Rc::new(Arr {
                    base: a.base,
                    elem: a.elem.clone(),
                    left: 0,
                    down: a.down,
                    len: 0,
                    dynamic: self.cx.k.alloc(16) as usize,
                }));
                (self.cx.k.alloc(8) as usize, ty)
            }
            _ => (self.cx.k.alloc(t.size() as usize) as usize, t),
        });
        let mut sig = Signature::new(self.cx.call_conv);
        if self.proc != NONE {
            sig.params.push(AbiParam::new(I64));
        }
        sig.returns.push(AbiParam::new(I64));
        let id = self
            .cx
            .module
            .declare_anonymous_function(&sig)
            .map_err(|e| e.to_string())?;
        let apart = Apart {
            key,
            facts: facts.clone(),
            id,
            frame: self.cx.k.add_frame(),
            slots,
            result: result.clone(),
            pending: Some(self.cx.scratches),
            owner: owner.clone(),
        };
        // Known before its body is compiled: the calls of itself are in there.
        let known = self.cx.apart.len();
        self.cx.apart.push(apart.clone());
        let from = self.cx.k.allocated();
        // The names of the body stand for this function's objects while it is compiled.
        let outer = (
            self.cx.scope.clone(),
            self.cx.vars.clone(),
            self.cx.texts.clone(),
        );
        for (d, obj) in objs {
            self.cx.texts.remove(&d);
            let variable = matches!(obj, Obj::Mem(..));
            self.cx.define(d, obj, variable);
        }
        let mut drv = std::mem::take(&mut self.drv);
        let range = body.text_range();
        let level = self.cx.scratches;
        self.cx.compiling.push(level);
        let done = function_at(self.cx, self.proc, Some(id), &mut drv, |fx| {
            let exit = fx.b.create_block();
            fx.frames.push(Frame {
                name: sub_name(body),
                call: rt::APART,
                file,
                body: range,
                exit,
                ret,
                result,
                varying: None,
                facts,
                text: false,
            });
            for (d, at, ty) in late {
                let address = fx.load_at(V::K(at as i64), &WORD);
                fx.cx.texts.remove(&d);
                fx.cx.define(d, Obj::At(address, ty), false);
            }
            fx.in_file(file, |fx| fx.body(body))?;
            fx.frames.pop();
            fx.jump_to_new(exit);
            if !fx.resumes.is_empty() {
                // shortcut: a function cannot be left and come back to; needs the state
                // of the calls kept by the process.
                return fx.unsupported(n, "a wait in a recursive procedure");
            }
            let zero = fx.b.ins().iconst(I64, 0);
            fx.b.ins().return_(&[zero]);
            Ok((std::mem::take(&mut fx.reads), true))
        });
        self.drv = drv;
        (self.cx.scope, self.cx.vars, self.cx.texts) = outer;
        self.cx.compiling.pop();
        match done {
            Ok((reads, _)) => {
                self.reads.extend(reads);
                self.cx.settle(level)?;
            }
            Err(e) => {
                self.cx.apart.truncate(known);
                let Cx {
                    deferred, apart, ..
                } = &mut *self.cx;
                deferred.retain(|d| apart.iter().any(|a| a.id == d.1));
                self.cx.settle(level)?;
                return Err(format!("{e}\n  called from {}", self.loc_text(n)));
            }
        }
        let slots: Vec<(usize, usize)> = (apart.slots.iter().flatten())
            .flat_map(|(at, ty, _)| match ty.arr().filter(|a| a.dynamic != 0) {
                Some(a) => vec![(*at, 8), (a.dynamic, 16)],
                None => vec![(*at, ty.size() as usize)],
            })
            .collect();
        self.cx.k.set_frame(apart.frame, &slots, from);
        Ok(apart)
    }

    /// A call of a subprogram compiled apart. The memory of the call under way, if it is
    /// one of the same subprogram, is kept aside for the time of the call.
    fn call_apart(&mut self, apart: &Apart, bound: Vec<(DeclId, Obj, bool)>) -> R<Option<(Ty, V)>> {
        let frame = V::K(apart.frame as i64);
        let chain = V::K(self.chain());
        self.call(
            rt::rt_push as *const () as usize,
            &[frame, V::K(self.loc), chain],
        );
        let mut outs = vec![];
        for ((_, obj, _), slot) in bound.into_iter().zip(&apart.slots) {
            let Some((at, ty, out)) = slot else { continue };
            if let Some(formal) = ty.arr().filter(|a| a.dynamic != 0) {
                let (from, actual) = match &obj {
                    Obj::Mem(from, Ty::Arr(a)) => (V::K(*from as i64), a.clone()),
                    Obj::At(from, Ty::Arr(a)) => (*from, a.clone()),
                    _ => return Err("internal: this parameter is not an array in memory".into()),
                };
                let (left, _, len) = self.bounds(&actual);
                let int = WORD;
                self.store(V::K(*at as i64), 0, &int, from);
                self.store(V::K(formal.dynamic as i64), 0, &int, left);
                self.store(V::K(formal.dynamic as i64), 8, &int, len);
                continue;
            }
            let v = match obj {
                Obj::Const(k, _) => V::K(k),
                Obj::Mem(from, _) if ty.composite() => V::K(from as i64),
                Obj::Mem(from, _) => self.load_at(V::K(from as i64), ty),
                Obj::At(from, _) => {
                    if *out {
                        outs.push((from, *at, ty.clone()));
                    }
                    if ty.composite() {
                        from
                    } else {
                        self.load_at(from, ty)
                    }
                }
                _ => return Err("internal: this parameter has no value in memory".into()),
            };
            self.store(V::K(*at as i64), 0, ty, v);
        }
        let f = self.cx.module.declare_func_in_func(apart.id, self.b.func);
        let state: Vec<Value> = (self.proc != NONE)
            .then(|| self.val(V::K(0)))
            .into_iter()
            .collect();
        self.deeper(1);
        self.b.ins().call(f, &state);
        self.deeper(-1);
        // What the call gave is taken before the memory of this call comes back.
        let kept = |fx: &mut Self, at: V, ty: &Ty| match ty.composite() {
            true => {
                let copy = fx.temp(ty.size());
                fx.copy(copy, at, V::K(ty.size() as i64));
                copy
            }
            false => fx.load_at(at, ty),
        };
        let result = match &apart.result {
            // Temporary memory holds the value; its bounds are copied for this call.
            Some((at, Ty::Arr(a))) if a.dynamic != 0 => {
                let v = self.load_at(V::K(*at as i64), &WORD);
                let (left, _, len) = self.bounds(a);
                Some((Err((a.clone(), left, len)), v))
            }
            Some((at, ty)) => Some((Ok(ty.clone()), kept(self, V::K(*at as i64), ty))),
            None => None,
        };
        self.temps = true;
        let outs: Vec<(V, V, Ty)> = outs
            .into_iter()
            .map(|(to, at, ty)| (to, kept(self, V::K(at as i64), &ty), ty))
            .collect();
        self.call(rt::rt_pop as *const () as usize, &[frame]);
        for (to, v, ty) in outs {
            self.store(to, 0, &ty, v);
        }
        Ok(result.map(|(ty, v)| match ty {
            Ok(ty) => (ty, v),
            Err((a, left, len)) => (self.sized(&a, left, a.down, len), v),
        }))
    }

    /// A condition: a boolean, or (VHDL-2008) a std_ulogic that is '1' or 'H'.
    fn cond(&mut self, n: &SyntaxNode) -> R<V> {
        let (ty, v) = self.expr(n, Some(&self.bool_ty()))?;
        match self.cx.cls(&ty) {
            Cls::Bool => Ok(v),
            Cls::Logic | Cls::Bit if ty.size() == 1 => Ok(if self.cx.cls(&ty) == Cls::Bit {
                v
            } else {
                self.is_one(v)
            }),
            _ => self.err(n, "expected a condition"),
        }
    }

    /// The condition of an `if`, computed now when it calls functions on nothing but generics
    /// and constants (`if not compareNoCase(Mode_g, "fast")`): the branch that is never taken
    /// may not even fit the types that the generics gave.
    fn settled(&mut self, n: &SyntaxNode) -> R<V> {
        let known = |fx: &Self, t: SyntaxToken| {
            let mut kinds = fx
                .targets(&t)
                .into_iter()
                .filter_map(|d| fx.cx.an.decl(d))
                .map(|d| d.kind);
            kinds.all(|k| {
                matches!(
                    k,
                    DeclKind::Constant
                        | DeclKind::Generic { .. }
                        | DeclKind::EnumLiteral
                        | DeclKind::Function
                        | DeclKind::GenerateParameter
                )
            })
        };
        // shortcut: only outside subprograms, where every constant is known at elaboration.
        let try_now = self.frames.is_empty()
            && n.descendants().any(|d| d.kind() == K::CALL_EXPR)
            && n.descendants_with_tokens()
                .filter_map(|e| e.into_token())
                .filter(|t| matches!(t.kind(), K::IDENT | K::EXT_IDENT))
                .all(|t| known(self, t));
        if try_now
            && let Some(Obj::Const(k, ty)) = self.fixed(Some(&self.bool_ty()), n)
            && self.cx.cls(&ty) == Cls::Bool
        {
            return Ok(V::K(k));
        }
        self.cond(n)
    }

    /// Appends the text of a report message to the kernel's message buffer.
    fn msg(&mut self, n: &SyntaxNode) -> R<()> {
        if let Some((file, actual)) = self.text_param(n) {
            return self.in_file(file, |fx| fx.msg(&actual));
        }
        match n.kind() {
            K::PAREN_EXPR => {
                return self.msg(&n.children().next().ok_or("internal: empty parentheses")?);
            }
            K::BINARY_EXPR if has(n, K::AMP) => {
                for part in n.children() {
                    self.msg(&part)?;
                }
                return Ok(());
            }
            K::CALL_EXPR => {
                let head = n.children().next().ok_or("internal: call without a name")?;
                let name = self.fn_name(&head);
                let image = head.kind() == K::ATTRIBUTE_NAME && name == "image";
                // `to_string(real, digits)` and `to_string(time, unit)`.
                if let ([arg, how], "to_string", false) =
                    (args(n).as_slice(), name.as_str(), self.string_fn(n))
                {
                    let (ty, v) = self.expr(arg, None)?;
                    let (how_ty, how) = self.expr(how, None)?;
                    let f = match (&ty, &how_ty) {
                        (Ty::Real(..), Ty::Int(..)) => rt::rt_msg_real_digits as *const () as usize,
                        (Ty::Time(..), Ty::Time(..)) => rt::rt_msg_time_unit as *const () as usize,
                        _ => return self.unsupported(n, "`to_string` with these arguments"),
                    };
                    self.call(f, &[v, how]);
                    return Ok(());
                }
                // shortcut: `justify` of textio with its arguments by position.
                if name == "justify" && !self.string_fn(n) {
                    let args = args(n);
                    let text = args.first().ok_or("internal: `justify` without a value")?;
                    let mark = self.call(rt::rt_msg_mark as *const () as usize, &[]);
                    self.msg(text)?;
                    let mut rest = [V::K(0), V::K(0)];
                    for (slot, arg) in rest.iter_mut().zip(&args[1..]) {
                        *slot = self.expr(arg, None)?.1;
                    }
                    let helper = rt::rt_msg_justify as *const () as usize;
                    self.call(helper, &[mark, rest[0], rest[1]]);
                    return Ok(());
                }
                if let ([arg], true) = (
                    args(n).as_slice(),
                    image || text_radix(&name).is_some() && !self.string_fn(n),
                ) {
                    let want = if image {
                        Some(self.prefix_ty(&head.children().next().ok_or("internal: no prefix")?)?)
                    } else {
                        None
                    };
                    let (ty, v) = self.expr(arg, want.as_ref())?;
                    let len = self.size_v(&ty);
                    let mut builtin = true;
                    match (self.cx.cls(&ty), &ty) {
                        (Cls::Int, _) => self.call(rt::rt_msg_int as *const () as usize, &[v]),
                        (Cls::Time, _) => self.call(rt::rt_msg_time as *const () as usize, &[v]),
                        (Cls::Real, _) => self.call(rt::rt_msg_real as *const () as usize, &[v]),
                        (Cls::LVec | Cls::Uns | Cls::Sgn, _) if !image => self.call(
                            rt::rt_msg_vec as *const () as usize,
                            &[v, len, V::K(text_radix(&name).unwrap_or(0))],
                        ),
                        (Cls::Logic, _) if !image => {
                            let at = self.addr_of(&ty, v);
                            self.call(
                                rt::rt_msg_vec as *const () as usize,
                                &[at, V::K(1), V::K(0)],
                            )
                        }
                        (_, Ty::Enum(d, ..)) => {
                            let table = self.cx.enum_table(*d)?;
                            self.call(
                                rt::rt_msg_enum as *const () as usize,
                                &[v, V::K(table as i64)],
                            )
                        }
                        (_, Ty::Arr(a))
                            if matches!(a.elem, Ty::Enum(..)) && name == "to_string" =>
                        {
                            let Ty::Enum(e, ..) = a.elem else {
                                unreachable!()
                            };
                            let table = self.cx.enum_table(e)?;
                            self.call(
                                rt::rt_msg_chars as *const () as usize,
                                &[v, len, V::K(table as i64)],
                            )
                        }
                        // A `to_string` of the design's own, for a type of its own.
                        _ if !image => {
                            builtin = false;
                            V::K(0)
                        }
                        _ => return self.unsupported(n, "the text image of this type"),
                    };
                    if builtin {
                        return Ok(());
                    }
                }
            }
            _ => {}
        }
        if n.kind() == K::SELECTED_NAME && has(n, K::ALL_KW) {
            // shortcut: the text of a line only where a message is built, as its length is not
            // known to the compiler; needs strings of dynamic length to be an expression.
            let l = self.place(&n.children().next().ok_or("internal: no prefix")?)?;
            if self.is_line(&l.ty) {
                self.call(rt::rt_msg_line as *const () as usize, &[l.addr]);
                return Ok(());
            }
        }
        if n.kind() == K::QUALIFIED_EXPR && n.children().count() == 2 {
            return self.msg(&n.children().last().unwrap());
        }
        if self.string_fn(n) {
            // shortcut: the function writes its result straight into the message, whatever its
            // length; a report inside such a function would mix with it. Needs dynamic strings.
            // A call still binding its parameters (its text argument is built now) keeps its mark.
            let pending = self.text_call.replace(n.text_range());
            self.cx.wanted = Some(Ty::Arr(Rc::new(Arr {
                base: self.cx.string,
                elem: Ty::Enum(self.cx.character, 0, 255),
                left: 1,
                down: false,
                len: UNCONSTRAINED,
                dynamic: 0,
            })));
            let done = self.expr(n, None);
            self.cx.wanted = None;
            // A function compiled apart, as it calls itself, gives its result as a value.
            if std::mem::replace(&mut self.text_call, pending).is_some() {
                let (ty, v) = done?;
                let bytes = self.size_v(&ty);
                self.call(rt::rt_msg_str as *const () as usize, &[v, bytes]);
                return Ok(());
            }
            return done.map(|_| ());
        }
        // A bare character literal is a character.
        let character = Ty::Enum(self.cx.character, 0, 255);
        let bare = tokens(n).any(|t| t.kind() == K::CHAR_LITERAL);
        let (ty, v) = self.expr(n, bare.then_some(&character))?;
        match (self.cx.cls(&ty), &ty) {
            (Cls::Str, _) => {
                let bytes = self.size_v(&ty);
                self.call(rt::rt_msg_str as *const () as usize, &[v, bytes])
            }
            (_, Ty::Enum(d, ..)) if *d == self.cx.character => {
                self.call(rt::rt_msg_code as *const () as usize, &[v])
            }
            _ => return self.err(n, "expected a string"),
        };
        Ok(())
    }

    /// A text whose length is only known when the simulation runs (`integer'image(x)`), as a
    /// string: built like a message, then moved to memory that lasts until the statement ends.
    fn text_value(&mut self, n: &SyntaxNode) -> R<(Ty, V)> {
        let mark = self.call(rt::rt_msg_mark as *const () as usize, &[]);
        self.msg(n)?;
        let slot = self.cx.k.alloc(16) as usize;
        self.temps = true;
        let v = self.call(
            rt::rt_msg_take as *const () as usize,
            &[mark, V::K(slot as i64)],
        );
        let ty = Ty::Arr(Rc::new(Arr {
            base: self.cx.string,
            elem: Ty::Enum(self.cx.character, 0, 255),
            left: 0,
            down: false,
            len: 0,
            dynamic: slot,
        }));
        Ok((ty, v))
    }

    /// The text a string parameter stands for, when its length is only known at run time.
    fn text_param(&self, n: &SyntaxNode) -> Option<(FileId, SyntaxNode)> {
        self.target(n)
            .filter(|_| n.kind() == K::NAME)
            .and_then(|(d, _)| self.cx.texts.get(&d).cloned())
    }

    /// Whether the length of the string `n` is only known when the simulation runs.
    fn dynamic_text(&mut self, n: &SyntaxNode) -> bool {
        n.descendants().any(|d| {
            let head = d.children().next().filter(|_| d.kind() == K::CALL_EXPR);
            let name = self.fn_name(head.as_ref().unwrap_or(&d));
            (d.kind() == K::ATTRIBUTE_NAME && name == "image")
                || (head.is_some() && (text_radix(&name).is_some() || name == "justify"))
                // What a line, or another access to a string, points to.
                || (d.kind() == K::SELECTED_NAME
                    && has(&d, K::ALL_KW)
                    && d.children().next().is_some_and(|prefix| {
                        (self.type_of(&prefix, None)).is_ok_and(|t| self.is_line(&t))
                            || (self.type_of(&d, None)).is_ok_and(|t| self.cx.cls(&t) == Cls::Str)
                    }))
                || self.text_param(&d).is_some()
                || self.string_fn(&d)
        })
    }

    /// Whether `n` calls a user function declared to return `string`: when functions of
    /// the packages have the name too (`to_string`), if one of the user's takes the call.
    fn string_fn(&mut self, n: &SyntaxNode) -> bool {
        let head = if n.kind() == K::CALL_EXPR {
            n.children().next()
        } else {
            Some(n.clone())
        };
        let named = head.filter(|h| {
            matches!(n.kind(), K::CALL_EXPR | K::NAME)
                && matches!(h.kind(), K::NAME | K::SELECTED_NAME)
        });
        let ids = named
            .as_ref()
            .and_then(last_ident)
            .map(|t| self.targets(&t))
            .unwrap_or_default();
        let user: Vec<DeclId> = (ids.iter().copied())
            .filter(|d| {
                let user = (self.cx.an.decl(*d)).is_some_and(|x| x.kind == DeclKind::Function)
                    && self.cx.std_name(*d).is_none();
                let mark = self
                    .body_of(*d)
                    .ok()
                    .filter(|_| user)
                    .and_then(|(_, body)| after(&body.children().next()?, K::RETURN_KW));
                mark.is_some_and(|m| identifier_key(&m.text().to_string()) == "string")
            })
            .collect();
        if user.is_empty() || user.len() == ids.len() {
            return !user.is_empty();
        }
        let elements = if n.kind() == K::CALL_EXPR {
            elements(n)
        } else {
            vec![]
        };
        // A function of the packages has the name too: the types must fit.
        matches!(
            self.overload_of(n, &user, &elements, false, true),
            Ok(Some(_))
        )
    }

    // std.textio.

    fn file_open(
        &mut self,
        var: V,
        name: &SyntaxNode,
        mode: Option<&SyntaxNode>,
        must: bool,
    ) -> R<V> {
        let (ty, text) = self.expr(name, None)?;
        if self.cx.cls(&ty) != Cls::Str {
            return self.err(name, "expected a file name");
        }
        let mode = match mode {
            Some(m) => self.expr(m, None)?.1,
            None => V::K(0),
        };
        let loc = if must { self.loc } else { -1 };
        let len = self.size_v(&ty);
        Ok(self.call(
            rt::rt_file_open as *const () as usize,
            &[var, text, len, mode, V::K(loc)],
        ))
    }

    /// The number of primary units in the unit `d` of a physical type.
    // shortcut: a value of any physical type is a `time`, so `'image` writes it in time
    // units; give these types their own kind when a design prints them.
    fn unit(&mut self, d: DeclId) -> R<i64> {
        let decl = self.cx.decl(d)?;
        if self.cx.std_name(d).is_some() {
            return unit_factor(&decl.name).ok_or_else(|| "unknown unit of time".into());
        }
        let node = self.decl_node(decl, &[K::UNIT_DECL])?;
        // `inch = 25400 um;`, or the primary unit.
        let Some(of) = child(&node, K::PHYSICAL_LITERAL) else {
            return Ok(1);
        };
        match self.in_file(decl.file, |fx| fx.expr(&of, None))? {
            (_, V::K(units)) => Ok(units),
            _ => self.err(&node, "a unit that is not a constant"),
        }
    }

    /// The type of the values of the file `f`, when it is not a file of text.
    fn file_elem(&mut self, f: &SyntaxNode) -> R<Option<Ty>> {
        let Some((_, decl)) = self.target(f) else {
            return Ok(None);
        };
        let Ok(node) = self.decl_node(decl, &[K::FILE_DECL, K::INTERFACE_OBJECT_DECL]) else {
            return Ok(None);
        };
        let of = self.in_file(decl.file, |fx| {
            let mark = child(&node, K::SUBTYPE_INDICATION)
                .and_then(|ind| ind.children().find(|c| c.kind() == K::NAME))
                .and_then(|mark| last_ident(&mark));
            let Some(ty) = mark.and_then(|t| fx.targets(&t).first().copied()) else {
                return Ok(None);
            };
            let ty = fx.cx.decl(ty)?;
            let Ok(node) = fx.decl_node(ty, &[K::TYPE_DECL]) else {
                return Ok(None);
            };
            let def = child(&node, K::FILE_TYPE_DEF).and_then(|def| after(&def, K::OF_KW));
            Ok(def.map(|of| (ty.file, of)))
        })?;
        let Some((file, of)) = of else {
            return Ok(None);
        };
        let ty = self.in_file(file, |fx| fx.marked(&of))?;
        let character = Ty::Enum(self.cx.character, 0, 255);
        let text = matches!(&ty, Ty::Arr(a) if a.elem == character && !ty.constrained());
        Ok((!text).then_some(ty))
    }

    /// `write(f, value)` and `read(f, variable [, length])` of a file that is not text: the
    /// bytes of the value as they are in memory, after their count when the type has no
    /// fixed length.
    // shortcut: the layout is vdbg's own, so such a file is read back by vdbg only; match
    // ModelSim's layout if a design exchanges binary files with it.
    fn raw_file(
        &mut self,
        n: &SyntaxNode,
        elem: Option<&Ty>,
        args: &[SyntaxNode],
        write: bool,
    ) -> R<()> {
        let (_, f) = self.expr(&args[0], None)?;
        // Without a type: the characters of a file of text, read into a string.
        let open = elem.map_or(2, |e| !e.constrained() as i64);
        let (open, loc) = (V::K(open), V::K(self.loc));
        if let (true, Some(elem)) = (write, elem) {
            let (ty, v) = self.expr(&args[1], Some(elem))?;
            let (len, addr) = (self.size_v(&ty), self.addr_of(&ty, v));
            let put = rt::rt_file_put as *const () as usize;
            self.call(put, &[f, addr, len, open, loc]);
            return Ok(());
        }
        let p = self.place(&args[1])?;
        if p.sig.is_some() || p.konst.is_some() {
            return self.err(n, "`read` needs a variable");
        }
        let len = self.size_v(&p.ty);
        let get = rt::rt_file_get as *const () as usize;
        let got = self.call(get, &[f, p.addr, len, open, loc]);
        if let (Some(count), Ty::Arr(a)) = (args.get(2), &p.ty) {
            // The number of elements that the file had.
            let each = self.size_v(&a.elem);
            let count = self.place(count)?;
            let got = self.ibin(Op::Div, got, each);
            self.store(count.addr, 0, &count.ty, got);
        }
        Ok(())
    }

    /// Appends a value's text, as textio writes it, to the kernel's message buffer.
    fn text(&mut self, n: &SyntaxNode, hex: bool) -> R<()> {
        // A bare character literal is a character.
        let character = Ty::Enum(self.cx.character, 0, 255);
        if self.text_param(n).is_some()
            || self.dynamic_text(n)
            || n.kind() == K::QUALIFIED_EXPR
                && n.children()
                    .next()
                    .is_some_and(|m| identifier_key(&m.text().to_string()) == "string")
        {
            return self.msg(n);
        }
        let (ty, v) = self.expr(n, needs_ctx(n).then_some(&character))?;
        let len = self.size_v(&ty);
        match (self.cx.cls(&ty), &ty) {
            (Cls::Str, _) => self.call(rt::rt_msg_str as *const () as usize, &[v, len]),
            (Cls::Int, _) => self.call(rt::rt_msg_int as *const () as usize, &[v]),
            (Cls::Time, _) => self.call(rt::rt_msg_time as *const () as usize, &[v]),
            (Cls::Real, _) => self.call(rt::rt_msg_real as *const () as usize, &[v]),
            (Cls::LVec | Cls::Uns | Cls::Sgn, _) => self.call(
                rt::rt_msg_vec as *const () as usize,
                &[v, len, V::K(hex as i64)],
            ),
            (_, Ty::Enum(d, ..)) if *d == self.cx.character => {
                self.call(rt::rt_msg_code as *const () as usize, &[v])
            }
            (_, Ty::Enum(d, ..)) => {
                let table = self.cx.enum_table(*d)?;
                self.call(
                    rt::rt_msg_char as *const () as usize,
                    &[v, V::K(table as i64)],
                )
            }
            // Characters are themselves, whatever the array type.
            (_, Ty::Arr(a)) if a.elem == character => {
                self.call(rt::rt_msg_str as *const () as usize, &[v, len])
            }
            (_, Ty::Arr(a)) if matches!(a.elem, Ty::Enum(..)) => {
                let Ty::Enum(e, ..) = a.elem else {
                    unreachable!()
                };
                let table = self.cx.enum_table(e)?;
                self.call(
                    rt::rt_msg_chars as *const () as usize,
                    &[v, len, V::K(table as i64)],
                )
            }
            _ => return self.unsupported(n, "writing a value of this type"),
        };
        Ok(())
    }

    /// The procedures of `std.textio` and the file operations; `false` if `name` is not one.
    fn textio(&mut self, n: &SyntaxNode, name: &str, args: &[SyntaxNode]) -> R<bool> {
        let argc =
            |fx: &Self, range: std::ops::RangeInclusive<usize>| match range.contains(&args.len()) {
                true => Ok(()),
                false => fx.err(n, &format!("wrong number of arguments for `{name}`")),
            };
        let loc = V::K(self.loc);
        match name {
            "write" | "hwrite" | "swrite" => {
                argc(self, 2..=4)?;
                let l = self.place(&args[0])?;
                if let (Ty::File, Some(elem)) = (&l.ty, self.file_elem(&args[0])?) {
                    self.raw_file(n, Some(&elem), args, true)?;
                    return Ok(true);
                }
                if l.ty == Ty::File && args.len() == 2 {
                    // `write(f, text)` of a text file: the characters, and no end of line.
                    let (_, f) = self.expr(&args[0], None)?;
                    self.text(&args[1], false)?;
                    self.call(rt::rt_file_write as *const () as usize, &[f, loc]);
                    return Ok(true);
                }
                if !self.is_line(&l.ty) {
                    return self.unsupported(n, "`write` to a file that is not text");
                }
                self.text(&args[1], name == "hwrite")?;
                let left = match args.get(2) {
                    Some(a) => self.expr(a, None)?.1,
                    None => V::K(0),
                };
                let field = match args.get(3) {
                    Some(a) => self.expr(a, None)?.1,
                    None => V::K(0),
                };
                self.call(
                    rt::rt_line_write as *const () as usize,
                    &[l.addr, left, field],
                );
            }
            "writeline" | "readline" | "tee" => {
                argc(self, 2..=2)?;
                let (_, f) = self.expr(&args[0], None)?;
                let l = self.place(&args[1])?;
                if name == "tee" {
                    self.call(rt::rt_line_echo as *const () as usize, &[l.addr]);
                }
                let helper = if name != "readline" {
                    rt::rt_writeline as *const () as usize
                } else {
                    rt::rt_readline as *const () as usize
                };
                self.call(helper, &[f, l.addr, loc]);
            }
            "read" | "hread" => {
                argc(self, 2..=3)?;
                let l = self.place(&args[0])?;
                if l.ty == Ty::File {
                    let elem = self.file_elem(&args[0])?;
                    self.raw_file(n, elem.as_ref(), args, false)?;
                    return Ok(true);
                }
                let p = self.place(&args[1])?;
                if !self.is_line(&l.ty) || p.sig.is_some() || p.konst.is_some() {
                    return self.unsupported(n, "this `read`: it needs a line and a variable");
                }
                match &p.ty {
                    Ty::Arr(a) => {
                        let Ty::Enum(e, ..) = a.elem else {
                            return self.unsupported(n, "reading a value of this type");
                        };
                        let table = self.cx.enum_table(e)?;
                        let args = [
                            l.addr,
                            p.addr,
                            self.size_v(&p.ty),
                            V::K(table as i64),
                            V::K((name == "hread") as i64),
                        ];
                        self.call(rt::rt_line_read_vec as *const () as usize, &args);
                    }
                    Ty::Int(..) | Ty::Enum(..) | Ty::Real(..) | Ty::Time(..) => {
                        let (kind, table) = match &p.ty {
                            Ty::Enum(e, ..) if *e == self.cx.character => (0, 0),
                            Ty::Enum(e, ..) => (2, self.cx.enum_table(*e)?),
                            Ty::Real(..) => (3, 0),
                            Ty::Time(..) => (4, 0),
                            _ => (1, 0),
                        };
                        let v = self.call(
                            rt::rt_line_read as *const () as usize,
                            &[l.addr, V::K(kind), V::K(table as i64)],
                        );
                        self.store(p.addr, 0, &p.ty, v);
                    }
                    _ => return self.unsupported(n, "reading a value of this type"),
                }
                // Without a `good` parameter, a value that is not there is an error.
                let ok = self.call(
                    rt::rt_read_ok as *const () as usize,
                    &[V::K(args.get(2).is_none() as i64), loc],
                );
                if let Some(good) = args.get(2) {
                    let g = self.place(good)?;
                    self.store(g.addr, 0, &g.ty, ok);
                }
            }
            "file_open" => {
                argc(self, 2..=4)?;
                // With a status parameter first, a file that cannot be opened is reported there.
                let status = match args.len() == 4
                    || args.len() == 3 && self.place(&args[0])?.ty != Ty::File
                {
                    true => Some(self.place(&args[0])?),
                    false => None,
                };
                let rest = &args[status.is_some() as usize..];
                let f = self.place(&rest[0])?;
                let result = self.file_open(f.addr, &rest[1], rest.get(2), status.is_none())?;
                if let Some(s) = status {
                    self.store(s.addr, 0, &s.ty, result);
                }
            }
            "file_close" => {
                argc(self, 1..=1)?;
                let f = self.place(&args[0])?;
                self.call(rt::rt_file_close as *const () as usize, &[f.addr]);
            }
            "deallocate" => {
                argc(self, 1..=1)?;
                let l = self.place(&args[0])?;
                if matches!(l.ty, Ty::Acc(_)) {
                    let (_, block) = self.load(&l);
                    self.call(rt::rt_free as *const () as usize, &[block]);
                    self.store(l.addr, 0, &l.ty, V::K(0));
                    return Ok(true);
                }
                self.call(rt::rt_line_clear as *const () as usize, &[l.addr]);
            }
            // Files are written without a buffer.
            "flush" => {}
            _ => return Ok(false),
        }
        Ok(true)
    }

    // Declarations.

    fn init_net(&mut self, net: u32, ty: &Ty, init: &SyntaxNode) -> R<()> {
        let (t, v) = self.expr(init, Some(ty))?;
        if t.size() != ty.size() {
            return self.err(init, "initial value of the wrong length");
        }
        self.in_range(ty, Some(init), &t, v);
        let cur = self.cx.k.nets[net as usize].cur as i64;
        self.store(V::K(cur), 0, ty, v);
        Ok(())
    }

    /// A constant or generic. Inside a subprogram it is computed by the
    /// code, as it may depend on parameters; elsewhere, at elaboration.
    fn constant(&mut self, ty: Option<&Ty>, init: &SyntaxNode) -> R<Obj> {
        if self.frames.is_empty() {
            self.eager(ty, init)
        } else {
            self.constant_inline(ty, init)
        }
    }

    /// A constant of a subprogram that depends on nothing the simulation computes, as
    /// `log2(x'length)`: known now, so it can size what is declared after it.
    fn fixed(&mut self, ty: Option<&Ty>, init: &SyntaxNode) -> Option<Obj> {
        let outer = self.cx.probe.replace((HashSet::new(), false));
        let obj = scratch(self.cx, |fx| {
            let obj = fx.constant_inline(ty, init)?;
            if fx.cx.probe.as_ref().is_some_and(|p| p.1) || matches!(obj, Obj::At(..)) {
                return Err("not known at elaboration".into());
            }
            let run = matches!(obj, Obj::Mem(..));
            Ok((obj, run))
        });
        self.cx.probe = outer;
        Some(Self::folded(obj.ok()?))
    }

    /// A scalar that elaboration computed in memory, as a constant of the code.
    fn folded(obj: Obj) -> Obj {
        match obj {
            // SAFETY: the code that just ran stored the scalar at `addr`.
            Obj::Mem(addr, Ty::Enum(d, ..)) => {
                Obj::Const(unsafe { *(addr as *const u8) } as i64, Ty::Enum(d, 0, 255))
            }
            Obj::Mem(addr, ty) if !ty.composite() => {
                Obj::Const(unsafe { *(addr as *const i64) }, ty)
            }
            obj => obj,
        }
    }

    /// A constant computed now, so that what is elaborated next can use it.
    fn eager(&mut self, ty: Option<&Ty>, init: &SyntaxNode) -> R<Obj> {
        let obj = scratch(self.cx, |fx| {
            let obj = fx.constant_inline(ty, init)?;
            if let Obj::At(addr, ty) = &obj {
                // Its size is computed by the code: the code leaves its address behind.
                let slot = fx.cx.k.alloc(8) as i64;
                fx.store(V::K(slot), 0, &WORD, *addr);
                return Ok(((Obj::At(V::K(slot), ty.clone()), true), true));
            }
            let run = matches!(obj, Obj::Mem(..));
            Ok(((obj, false), run))
        })?;
        let (Obj::At(V::K(slot), Ty::Arr(a)), true) = &obj else {
            let obj = Self::folded(obj.0);
            // Elaboration stops on a value out of its subtype: the code that would check
            // it never runs for a folded constant.
            if let (Some(ty), Obj::Const(k, _)) = (ty, &obj)
                && let Some((l, r)) = bounds_f64(ty)
            {
                let x = if matches!(ty, Ty::Real(..)) {
                    f64::from_bits(*k as u64)
                } else {
                    *k as f64
                };
                if !(l.min(r)..=l.max(r)).contains(&x) {
                    let way = if l > r { "downto" } else { "to" };
                    let value = init.text().to_string();
                    return self.err(
                        init,
                        &format!(
                            "(vsim-3421) Value {} is out of range {l} {way} {r}",
                            value.trim()
                        ),
                    );
                }
            }
            return Ok(obj);
        };
        // The code has run: the value gets memory of its own, and bounds that are now known.
        // SAFETY: the code stored the address of the value in `slot`, its left bound and
        // length at `a.dynamic`, and the value lives until the next statement runs.
        unsafe {
            let from = *(*slot as *const i64) as *const u8;
            let [left, len] = *(a.dynamic as *const [i64; 2]);
            let ty = a.with(left, a.down, len.max(0) as u32);
            let to = self.cx.k.alloc(ty.size().max(1) as usize) as usize;
            std::ptr::copy_nonoverlapping(from, to as *mut u8, ty.size() as usize);
            Ok(Obj::Mem(to, ty))
        }
    }

    /// A constant: folded when a static scalar, else stored by the code being compiled.
    fn constant_inline(&mut self, ty: Option<&Ty>, init: &SyntaxNode) -> R<Obj> {
        let (t, v) = self.expr(init, ty)?;
        if let Some(ty) = ty {
            self.in_range(ty, Some(init), &t, v);
        }
        let ty = ty.filter(|ty| ty.constrained()).unwrap_or(&t).clone();
        if t.dynamic() || ty.dynamic() {
            self.same_size(init, &t, &ty)?;
            let bytes = self.size_v(&ty);
            let addr = self.temp_v(bytes);
            self.store(addr, 0, &ty, v);
            return Ok(Obj::At(addr, ty));
        }
        if t.size() != ty.size() || t.composite() != ty.composite() {
            return self.err(init, "the value does not fit the type");
        }
        match v {
            V::K(k) if !ty.composite() => Ok(Obj::Const(k, ty)),
            _ => {
                let addr = self.cx.k.alloc(ty.size() as usize) as usize;
                self.store(V::K(addr as i64), 0, &ty, v);
                Ok(Obj::Mem(addr, ty))
            }
        }
    }

    fn decl(&mut self, n: &SyntaxNode) -> R<()> {
        let kind = n.kind();
        match kind {
            K::SIGNAL_DECL | K::CONSTANT_DECL | K::VARIABLE_DECL => {}
            K::FILE_DECL => {
                self.set_loc(n);
                for id in child(n, K::IDENT_LIST).iter().flat_map(idents) {
                    let d = self.decl_at(&id)?;
                    let addr = self.cx.k.alloc(8) as usize;
                    self.cx.define(d, Obj::Mem(addr, Ty::File), true);
                    if let Some(info) = child(n, K::FILE_OPEN_INFO) {
                        let name = info
                            .children()
                            .last()
                            .ok_or("internal: file without a name")?;
                        let mode = info.children().next().filter(|_| has(&info, K::OPEN_KW));
                        self.file_open(V::K(addr as i64), &name, mode.as_ref(), true)?;
                    }
                }
                return Ok(());
            }
            // A range out of its type mark is an error even in a subtype nothing uses.
            K::SUBTYPE_DECL if self.frames.is_empty() => {
                if let Some(ind) = child(n, K::SUBTYPE_INDICATION)
                    && let Err(e) = self.subtype(&ind)
                    && e.contains(" is not within ")
                {
                    return Err(e);
                }
                return Ok(());
            }
            // Types are evaluated where they are used; subprograms when called.
            K::TYPE_DECL
            | K::SUBTYPE_DECL
            | K::COMPONENT_DECL
            | K::CONFIGURATION_SPEC
            | K::ATTRIBUTE_DECL
            | K::ATTRIBUTE_SPEC
            | K::USE_CLAUSE
            | K::SUBPROGRAM_DECL
            | K::SUBPROGRAM_BODY
            | K::ALIAS_DECL
            | K::PACKAGE_INSTANTIATION_DECL
            | K::NAME
            | K::SELECTED_NAME => return Ok(()),
            // `disconnect s : t after 5 ns;`: when a guarded assignment whose guard turns
            // false stops driving `s`.
            // shortcut: `others` and `all` hold for every guarded signal of the design
            // declared after them, whatever its type; keep them by region if a design mixes them.
            K::DISCONNECTION_SPEC => {
                let Some(time) = after(n, K::AFTER_KW) else {
                    return self.err(n, "a disconnection specification without a time");
                };
                let time = self.kint(&time)?;
                let mut names = n
                    .children_with_tokens()
                    .take_while(|c| c.kind() != K::COLON);
                let named: Vec<SyntaxNode> = names.by_ref().filter_map(|c| c.into_node()).collect();
                if named.is_empty() {
                    self.cx.disconnects.insert(NONE, time);
                }
                for name in named {
                    let (_, net) = self.signal(&name)?;
                    self.cx.disconnects.insert(net, time);
                }
                return Ok(());
            }
            _ => return self.unsupported(n, "this declaration"),
        }
        self.set_loc(n);
        let ind = child(n, K::SUBTYPE_INDICATION).ok_or("internal: object without a subtype")?;
        let ty = self.subtype(&ind)?;
        let init = after(n, K::COLON_EQ);
        for id in child(n, K::IDENT_LIST).iter().flat_map(idents) {
            let d = self.decl_at(&id)?;
            let fixed = match (kind, &init, self.frames.is_empty()) {
                (K::CONSTANT_DECL, Some(init), false) => self.fixed(Some(&ty), init),
                _ => None,
            };
            let is_fixed = fixed.is_some();
            let obj = match (kind, &init) {
                _ if is_fixed => fixed.unwrap(),
                (K::VARIABLE_DECL, _) if matches!(ty, Ty::Prot(_)) => {
                    let Ty::Prot(t) = ty else { unreachable!() };
                    self.new_protected(t)?
                }
                (K::CONSTANT_DECL, Some(init)) => self.constant(Some(&ty), init)?,
                // A deferred constant: its value is found in the package body when it is used.
                (K::CONSTANT_DECL, None) => return Ok(()),
                _ if !ty.constrained() => return self.err(n, "an object needs a constrained type"),
                (K::SIGNAL_DECL, _) => {
                    let net = self.cx.new_net(
                        format!("{}/{}", self.cx.path, identifier_key(id.text())),
                        &ty,
                    )?;
                    if let Some(init) = &init {
                        self.init_net(net, &ty, init)?;
                    }
                    // A guarded signal: its drivers can be disconnected.
                    self.cx.k.nets[net as usize].kind =
                        has(n, K::BUS_KW) as u8 + 2 * has(n, K::REGISTER_KW) as u8;
                    let mut found = vec![];
                    self.resolutions(&ind, &ty, 0, &mut found)?;
                    for (off, size, f) in found {
                        let (id, buf) = self.resolver(&ind, f)?;
                        let part = (id, net, off as usize, size as usize, buf);
                        self.cx.resolvers.push(part);
                    }
                    Obj::Sig {
                        net,
                        off: 0,
                        ty: ty.clone(),
                    }
                }
                _ if ty.arr().is_some_and(|a| a.dynamic != 0) => {
                    let a = ty.arr().unwrap();
                    if a.elem.dynamic() || !a.elem.constrained() {
                        return self.unsupported(
                            n,
                            "an array of this type with bounds only known when the simulation runs",
                        );
                    }
                    // Zeroed: the first literal of an enumeration, its default value.
                    // shortcut: the memory lasts until the statement that called the subprogram
                    // ends, and its address does not survive a wait in a procedure.
                    let size = self.size_v(&ty);
                    self.temps = true;
                    let addr = self.call(rt::rt_tmp as *const () as usize, &[size]);
                    if !matches!(a.elem, Ty::Enum(..)) {
                        // Each element starts from the default value of its type.
                        let one = a.elem.size() as usize;
                        let blank = self.cx.k.alloc(one);
                        // SAFETY: `blank` was just allocated with this length.
                        a.elem
                            .default_init(unsafe { std::slice::from_raw_parts_mut(blank, one) });
                        self.call(
                            rt::rt_repeat as *const () as usize,
                            &[addr, V::K(blank as i64), V::K(one as i64), size],
                        );
                    }
                    if let Some(init) = &init {
                        let (t, v) = self.expr(init, Some(&ty))?;
                        self.same_size(init, &t, &ty)?;
                        self.store(addr, 0, &ty, v);
                    }
                    Obj::At(addr, ty.clone())
                }
                _ => {
                    let addr = self.cx.k.alloc(ty.size() as usize);
                    // SAFETY: `addr` was just allocated with this length.
                    ty.default_init(unsafe {
                        std::slice::from_raw_parts_mut(addr, ty.size() as usize)
                    });
                    if !self.frames.is_empty() {
                        // A subprogram's variable starts from its default value at every call.
                        let blank = self.cx.k.alloc(ty.size() as usize);
                        // SAFETY: as above.
                        ty.default_init(unsafe {
                            std::slice::from_raw_parts_mut(blank, ty.size() as usize)
                        });
                        self.copy(
                            V::K(addr as i64),
                            V::K(blank as i64),
                            V::K(ty.size() as i64),
                        );
                    }
                    if let Some(init) = &init {
                        let (t, v) = self.expr(init, Some(&ty))?;
                        if t.dynamic() {
                            // A length that the code computes is checked when it runs.
                            self.same_size(init, &t, &ty)?;
                        } else if t.size() != ty.size() {
                            return self.err(init, "initial value of the wrong length");
                        }
                        self.in_range(&ty, Some(init), &t, v);
                        self.store(V::K(addr as i64), 0, &ty, v);
                    }
                    Obj::Mem(addr as usize, ty.clone())
                }
            };
            let variable = kind == K::VARIABLE_DECL
                || matches!(obj, Obj::Mem(..) | Obj::At(..))
                    && !self.frames.is_empty()
                    && !is_fixed;
            if matches!(obj, Obj::Mem(..)) {
                let scope = self.frames.last().map_or(String::new(), |f| f.name.clone());
                self.local(&scope, identifier_key(id.text()).to_string(), &obj)?;
            }
            self.cx.define(d, obj, variable);
        }
        Ok(())
    }

    /// A value written after `-g`, read as the type of its generic: `8`, `16#FF#`, `true`,
    /// `idle`, `2.5`, `10ns`, `hello`, `0101`.
    fn given(&mut self, ty: &Ty, text: &str) -> R<Obj> {
        let bare = text.trim().trim_matches('"');
        let literal = |fx: &Self, d: DeclId, word: &str| -> R<i64> {
            let quoted = format!("'{word}'");
            let found = (fx.cx.literals(d)?.iter())
                .position(|l| l.eq_ignore_ascii_case(word) || *l == quoted);
            found
                .map(|i| i as i64)
                .ok_or_else(|| format!("`{word}` is not a value of the generic's type"))
        };
        match (self.cx.cls(ty), ty) {
            (Cls::Int, _) => {
                let digits = bare.replace('_', "");
                let value = match digits.trim_end_matches('#').split_once('#') {
                    Some((base, digits)) => base
                        .parse()
                        .ok()
                        .and_then(|base| i64::from_str_radix(digits, base).ok()),
                    None => digits.parse().ok(),
                };
                let value = value.ok_or("expected an integer")?;
                Ok(Obj::Const(value, ty.clone()))
            }
            (Cls::Real, _) => {
                let x: f64 = bare.parse().map_err(|_| "expected a real number")?;
                Ok(Obj::Const(x.to_bits() as i64, REAL))
            }
            (Cls::Time, _) => {
                let text = bare.replace(' ', "").to_ascii_lowercase();
                let digits = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
                let unit = match &text[digits.len()..] {
                    "fs" => 1.0,
                    "ps" => 1e3,
                    "ns" => 1e6,
                    "us" => 1e9,
                    "ms" => 1e12,
                    "sec" => 1e15,
                    _ => return Err("expected a time, as 10ns".into()),
                };
                let x: f64 = digits.parse().map_err(|_| "expected a time, as 10ns")?;
                Ok(Obj::Const((x * unit).round() as i64, TIME))
            }
            (_, Ty::Enum(d, ..)) => Ok(Obj::Const(literal(self, *d, bare)?, ty.clone())),
            // A string, or a vector written as its elements: `0101`.
            (_, Ty::Arr(a)) if matches!(a.elem, Ty::Enum(..)) => {
                let Ty::Enum(d, ..) = a.elem else {
                    unreachable!()
                };
                let values = if d == self.cx.character {
                    // shortcut: the characters of Latin-1, each one byte.
                    bare.chars()
                        .map(|c| Ok(c as i64))
                        .collect::<R<Vec<i64>>>()?
                } else {
                    (bare.chars())
                        .map(|c| literal(self, d, &c.to_string()))
                        .collect::<R<Vec<i64>>>()?
                };
                let len = values.len() as u32;
                // The bounds of a value written out; `bind` checks them against the generic's.
                let ty = match d == self.cx.character {
                    true => a.with(1, false, len),
                    false => a.with(len as i64 - 1, true, len),
                };
                let addr = self.cx.k.alloc(values.len()) as usize;
                for (i, v) in values.iter().enumerate() {
                    // SAFETY: `addr` was just allocated with this length.
                    unsafe { *(addr as *mut u8).add(i) = *v as u8 };
                }
                Ok(Obj::Mem(addr, ty))
            }
            _ => Err("a value of this type cannot be given on the command line yet".into()),
        }
    }

    /// An actual bound to a port or generic, seen with the formal's type.
    fn bind(
        &mut self,
        formal: &SyntaxNode,
        name: &str,
        ty: &Ty,
        actual: Obj,
        is_port: bool,
    ) -> R<Obj> {
        let aty = match &actual {
            Obj::Const(_, t) | Obj::Mem(_, t) | Obj::At(_, t) | Obj::Sig { ty: t, .. } => t,
            Obj::Prot(_) | Obj::Via(..) => return Ok(actual),
        };
        let same_shape = ty.composite() == aty.composite();
        if !same_shape || ty.constrained() && ty.size() != aty.size() {
            return self.err(
                formal,
                &format!(
                    "the value given to `{name}` in {} does not fit its type",
                    self.cx.path
                ),
            );
        }
        let ty = if ty.constrained() {
            ty.clone()
        } else {
            aty.clone()
        };
        if let (Obj::Sig { net, off, .. }, true) = (&actual, is_port) {
            self.cx
                .probe(format!("{}/{name}", self.cx.path), *net, *off, &ty)?;
        }
        Ok(match actual {
            Obj::Const(k, _) => Obj::Const(k, ty),
            Obj::Mem(a, _) => Obj::Mem(a, ty),
            Obj::At(a, _) => Obj::At(a, ty),
            Obj::Sig { net, off, .. } => Obj::Sig { net, off, ty },
            other @ (Obj::Prot(_) | Obj::Via(..)) => other,
        })
    }

    // Concurrent statements.

    /// A declarative part, then the statements after `begin`.
    fn region(&mut self, n: &SyntaxNode) -> R<()> {
        let mut statements = !has(n, K::BEGIN_KW);
        for el in n.children_with_tokens() {
            match el.as_node() {
                None => statements |= el.kind() == K::BEGIN_KW,
                Some(c) if c.kind() == K::LABEL => {}
                Some(c) if statements => self.concurrent(c)?,
                // The header of a block: `block` has dealt with it.
                Some(c)
                    if matches!(
                        c.kind(),
                        K::GENERIC_CLAUSE
                            | K::PORT_CLAUSE
                            | K::GENERIC_MAP_ASPECT
                            | K::PORT_MAP_ASPECT
                    ) || (self.cx.guard.as_ref())
                        .is_some_and(|g| g.0 == *c && g.2 == self.cx.file) => {}
                Some(c) => self.decl(c)?,
            }
        }
        Ok(())
    }

    /// The inside of a block statement: its generics and ports as `maps` gives them, its
    /// guard, then its declarations and statements.
    fn block(&mut self, n: &SyntaxNode, maps: Option<[HashMap<String, Obj>; 2]>) -> R<()> {
        if let Some(maps) = maps {
            self.interface(n, self.cx.file, &maps, false)?;
            // A port left open is a signal of the block.
            for decl in (child(n, K::PORT_CLAUSE).iter())
                .flat_map(|c| c.descendants())
                .filter(|d| d.kind() == K::INTERFACE_OBJECT_DECL)
            {
                for id in child(&decl, K::IDENT_LIST).iter().flat_map(idents) {
                    let (d, key) = (self.decl_at(&id)?, identifier_key(id.text()));
                    if let Some(Obj::Sig { net, off, ty }) = maps[1].get(&*key) {
                        // The port is the signal it is mapped to, under its own name too.
                        let name = format!("{}/{key}", self.cx.path);
                        self.cx.probe(name, *net, *off, ty)?;
                    }
                    if maps[1].contains_key(&*key) {
                        continue;
                    }
                    let ind = child(&decl, K::SUBTYPE_INDICATION)
                        .ok_or("internal: interface without a subtype")?;
                    let ty = self.subtype(&ind)?;
                    let net = self.cx.new_net(format!("{}/{key}", self.cx.path), &ty)?;
                    if let Some(init) = after(&decl, K::COLON_EQ) {
                        self.init_net(net, &ty, &init)?;
                    }
                    self.cx.define(d, Obj::Sig { net, off: 0, ty }, false);
                }
            }
        }
        // `b : block (en = '1')`: the signal GUARD, which follows the expression.
        let mut after_paren = (n.children_with_tokens())
            .skip_while(|e| e.kind() != K::LPAREN)
            .take_while(|e| e.kind() != K::RPAREN && e.kind() != K::BEGIN_KW);
        let condition = after_paren.find_map(|e| e.into_node());
        if let (Some(condition), Some(keyword)) = (
            condition.filter(|_| child(n, K::LABEL).is_some() || has(n, K::LPAREN)),
            n.children_with_tokens()
                .filter_map(|e| e.into_token())
                .find(|t| t.kind() == K::BLOCK_KW),
        ) {
            let ty = self.bool_ty();
            let net = self.cx.new_net(format!("{}/guard", self.cx.path), &ty)?;
            // vfl declares the implicit signal at the keyword `block`.
            let own = self.decl_at(&keyword).ok();
            // In the condition of an inner block, `guard` is the guard of the outer one,
            // or a signal of that name.
            let outer = match self.cx.guard.clone() {
                Some((_, outer, _)) => Some((outer, 0)),
                None => self.signal_named(n, "guard")?,
            };
            if let (Some(d), Some((net, off))) = (own, outer) {
                let ty = ty.clone();
                self.cx.define(d, Obj::Sig { net, off, ty }, false);
            }
            let drv = self.cx.k.add_driver(net);
            self.cx.k.drive(drv, 0, 1);
            // GUARD has the value of the condition in the cycle where a signal of the
            // condition changes: no process, the kernel computes it before any runs.
            let before = self.cx.funcs.len();
            let mut reads = vec![];
            compile(self.cx, NONE, |fx| {
                let (_, value) = fx.expr(&condition, Some(&ty))?;
                fx.call(
                    rt::rt_imply as *const () as usize,
                    &[V::K(drv as i64), value],
                );
                reads = fx.reads.iter().map(|r| r.0).collect();
                let zero = fx.b.ins().iconst(I64, 0);
                fx.b.ins().return_(&[zero]);
                Ok(())
            })?;
            if let Some((id, _)) = self.cx.funcs.get(before) {
                self.cx.implied.push((*id, reads));
            }
            if let Some(d) = own {
                let ty = ty.clone();
                self.cx.define(d, Obj::Sig { net, off: 0, ty }, false);
            }
            self.cx.guard = Some((condition, net, self.cx.file));
        }
        self.region(n)
    }

    fn concurrent(&mut self, n: &SyntaxNode) -> R<()> {
        let first = self.cx.k.procs.len();
        let done = self.concurrent_stmt(n);
        // Where each process it made is written; those of an instance know already.
        let place = self.loc_text(n);
        for proc in &mut self.cx.k.procs[first..] {
            if proc.place.is_empty() {
                proc.place = place.clone();
            }
        }
        done
    }

    fn concurrent_stmt(&mut self, n: &SyntaxNode) -> R<()> {
        self.set_loc(n);
        let name = label(n).unwrap_or_else(|| {
            format!(
                "line__{}",
                self.cx.an.files()[self.cx.file as usize]
                    .line_index
                    .line(n.text_range().start())
                    + 1
            )
        });
        match n.kind() {
            K::PROCESS_STMT => process(self.cx, &name, |fx, start| {
                let mut sens = None;
                let mut body = false;
                for el in n.children_with_tokens() {
                    match el.as_node() {
                        None if el.kind() == K::BEGIN_KW => {
                            body = true;
                            fx.jump_to_new(start);
                        }
                        None => {}
                        Some(c) if c.kind() == K::LABEL => {}
                        Some(c) if c.kind() == K::SENSITIVITY_LIST && !body => {
                            let mark = fx.reads.len();
                            for name in c.children() {
                                fx.signal(&name)?;
                            }
                            // `process (all)`: what the body reads.
                            let list = fx.reads.split_off(mark);
                            sens = Some(if has(c, K::ALL_KW) { None } else { Some(list) });
                        }
                        Some(c) if body => fx.stmt(c)?,
                        Some(c) => fx.decl(c)?,
                    }
                }
                match sens {
                    Some(_) if !fx.resumes.is_empty() => fx.err(
                        n,
                        "a process with a sensitivity list cannot wait, also in a procedure it calls",
                    ),
                    Some(list) => {
                        let edge = if list.is_some() { fx.clock_edge(n) } else { None };
                        let list = list.unwrap_or_else(|| std::mem::take(&mut fx.reads));
                        fx.wait(Some(list), None, V::K(-1))?;
                        if let Some(edge) = edge {
                            fx.cx.k.waits.last_mut().unwrap().edges.push(edge);
                        }
                        Ok(())
                    }
                    None if fx.resumes.is_empty() => fx.err(n, "a process with neither a sensitivity list nor a wait statement never suspends"),
                    None => Ok(()),
                }
            }),
            // A concurrent statement is a process sensitive to what it reads.
            K::SIGNAL_ASSIGN_STMT
            | K::SELECTED_ASSIGN_STMT
            | K::ASSERT_STMT
            | K::PROCEDURE_CALL_STMT => process(self.cx, &name, |fx, start| {
                fx.jump_to_new(start);
                let guarded = n
                    .descendants_with_tokens()
                    .any(|t| t.kind() == K::GUARDED_KW);
                if guarded {
                    // `s <= guarded x;` assigns while the guard of the block is true.
                    let (net, off) = match fx.cx.guard.clone() {
                        Some((_, net, _)) => (net, 0),
                        None => fx.named_guard(n)?,
                    };
                    fx.reads.push((net, off, 1));
                    let cur = fx.cx.k.nets[net as usize].cur as i64 + off as i64;
                    let open = fx.load_at(V::K(cur), &fx.bool_ty());
                    let (then, quiet) = (fx.b.create_block(), fx.b.create_block());
                    let done = fx.b.create_block();
                    fx.branch(open, then, quiet);
                    fx.b.switch_to_block(then);
                    fx.stmt(n)?;
                    fx.b.ins().jump(done, &[]);
                    // While the guard is false, the driver of a guarded signal is
                    // disconnected, after the time of its disconnection specification.
                    fx.b.switch_to_block(quiet);
                    let mut before = n.children_with_tokens().take_while(|c| c.kind() != K::LTE);
                    let target = before.by_ref().filter_map(|c| c.into_node()).last();
                    let target = match target {
                        Some(t) => Some(fx.place(&t)?),
                        None => None,
                    };
                    let kind = |s: u32| fx.cx.k.nets[s as usize].kind;
                    if let Some((p, s)) = target.and_then(|p| p.sig.map(|s| (p, s)))
                        && kind(s) != 0
                    {
                        let after = fx.cx.disconnects.get(&s).or(fx.cx.disconnects.get(&NONE));
                        let after = V::K(after.copied().unwrap_or(0));
                        fx.disconnect(n, &p, after, 0)?;
                    }
                    fx.jump_to_new(done);
                } else {
                    fx.stmt(n)?;
                }
                let reads = std::mem::take(&mut fx.reads);
                fx.wait(Some(reads), None, V::K(-1))
            }),
            K::COMPONENT_INSTANTIATION_STMT => self.instantiate(n, &name),
            // Declarations of its own around concurrent statements.
            K::BLOCK_STMT => {
                // Its generics and ports, as an instance has them.
                let maps = match child(n, K::GENERIC_CLAUSE).or(child(n, K::PORT_CLAUSE)) {
                    Some(_) => Some(self.associate(n, n, self.cx.file, &name)?),
                    None => None,
                };
                let path = self.cx.path.clone();
                self.cx.path = format!("{path}/{name}");
                let guard = self.cx.guard.clone();
                let done = self.block(n, maps);
                (self.cx.path, self.cx.guard) = (path, guard);
                done
            }
            K::FOR_GENERATE_STMT => {
                let (Some(id), Some(range), Some(body)) = (
                    idents(n).next(),
                    parts(n).next(),
                    child(n, K::GENERATE_BODY),
                ) else {
                    return self.err(n, "malformed generate statement");
                };
                let d = self.decl_at(&id)?;
                let (left, down, len) = self.krange(&range)?;
                let ty = self.range_ty(&range).unwrap_or(Ty::Int(left, i64::MAX));
                let path = self.cx.path.clone();
                for i in 0..len as i64 {
                    let value = if down { left - i } else { left + i };
                    self.cx.define(d, Obj::Const(value, ty.clone()), false);
                    self.cx.path = format!("{path}/{name}({value})");
                    self.region(&body)?;
                }
                self.cx.path = path;
                Ok(())
            }
            K::IF_GENERATE_STMT => {
                // Conditions and bodies alternate; a body without a condition is the `else`.
                let mut taken = true;
                for part in parts(n) {
                    if part.kind() != K::GENERATE_BODY {
                        let ((), [k]) = self.statics(&part, |fx| {
                            let (ty, v) = fx.expr(&part, Some(&fx.bool_ty()))?;
                            match fx.cx.cls(&ty) {
                                Cls::Bool => Ok(((), [v])),
                                _ => fx.err(&part, "a generate condition must be a boolean"),
                            }
                        })?;
                        taken = k != 0;
                    } else if taken {
                        let path = self.cx.path.clone();
                        self.cx.path = format!("{path}/{name}");
                        self.region(&part)?;
                        self.cx.path = path;
                        break;
                    } else {
                        taken = true;
                    }
                }
                Ok(())
            }
            _ => self.unsupported(n, "this concurrent statement"),
        }
    }

    fn instantiate(&mut self, n: &SyntaxNode, name: &str) -> R<()> {
        let Some(unit) =
            parts(n).find(|c| !matches!(c.kind(), K::GENERIC_MAP_ASPECT | K::PORT_MAP_ASPECT))
        else {
            return self.err(n, "instantiation without a unit");
        };
        // `entity lib.name(arch)` parses as a call.
        let (unit, mut arch) = match unit.kind() {
            K::CALL_EXPR => (
                unit.children().next().unwrap_or(unit.clone()),
                args(&unit)
                    .first()
                    .map(|a| identifier_key(&a.text().to_string()).to_string()),
            ),
            _ => (unit, None),
        };
        let (mut config, mut maps_of) = (None, None);
        let mut defaults_of = None;
        let ent = match self.target(&unit) {
            _ if has(n, K::CONFIGURATION_KW) => {
                let name = last_ident(&unit).map(|t| identifier_key(t.text()).to_string());
                let b = self.cx.configuration(&name.unwrap_or_default())?;
                (arch, config) = (b.arch, b.config);
                Some(b.ent)
            }
            Some((d, decl)) if decl.kind == DeclKind::Entity => Some(d.unit),
            Some((_, decl)) if decl.kind == DeclKind::Component => {
                let component = identifier_key(&decl.name).to_string();
                defaults_of = Some((self.decl_node(decl, &[K::COMPONENT_DECL])?, decl.file));
                match self.binding(n, name, &component)? {
                    Some(Some(b)) => {
                        (arch, config) = (b.arch, b.config);
                        if let Some((file, ind)) = b.maps {
                            let node = self.decl_node(decl, &[K::COMPONENT_DECL])?;
                            maps_of = Some((file, ind, node, decl.file));
                        }
                        Some(b.ent)
                    }
                    // `use open`: the instance stays empty.
                    Some(None) => return Ok(()),
                    // The default binding of a component: the entity of the same name.
                    None => self.cx.find_entity(&decl.name),
                }
            }
            _ => None,
        };
        let Some(ent) = ent else {
            // Not VHDL: a Verilog module of that name, whatever its case.
            let wanted = last_ident(&unit)
                .map(|t| identifier_key(t.text()))
                .unwrap_or_default();
            let module = self
                .cx
                .vl
                .modules
                .keys()
                .find(|m| m.to_lowercase() == wanted)
                .cloned();
            let Some(module) = module else {
                // A component without an entity of its name stays empty, as in ModelSim.
                if defaults_of.is_some() {
                    crate::out!(
                        "# ** Warning: (vsim-3473) Component instance \"{name} : {}\" is not bound.",
                        unit.text()
                    );
                    crate::out!("#    Time: 0 ns  Iteration: 0  Instance: {}", self.cx.path);
                    return Ok(());
                }
                return self.err(n, &format!("no entity found for `{}`", unit.text()));
            };
            return self.instantiate_verilog(n, name, &module);
        };
        let arch = self.cx.find_arch(ent, arch.as_deref())?;
        let entity = self.cx.unit_node(ent)?;
        let efile = self.cx.an.units()[ent as usize].file;
        let path = format!("{}/{name}", self.cx.path);
        let maps = match maps_of {
            None => {
                let mut maps = self.associate(n, &entity, efile, name)?;
                // A generic that the instance leaves out takes the default of the component,
                // not that of the entity.
                if let Some((component, cfile)) = defaults_of {
                    // A default may be written with the generics before it.
                    let saved = self.cx.scope.clone();
                    self.interface(&component, cfile, &maps, false)?;
                    let done = self.in_file(cfile, |fx| {
                        let generics = child(&component, K::GENERIC_CLAUSE);
                        for decl in generics.iter().flat_map(|g| g.descendants()) {
                            let (Some(init), Some(ind)) = (
                                after(&decl, K::COLON_EQ),
                                child(&decl, K::SUBTYPE_INDICATION),
                            ) else {
                                continue;
                            };
                            if decl.kind() != K::INTERFACE_OBJECT_DECL {
                                continue;
                            }
                            for id in child(&decl, K::IDENT_LIST).iter().flat_map(idents) {
                                let key = identifier_key(id.text()).to_string();
                                if let std::collections::hash_map::Entry::Vacant(e) =
                                    maps[0].entry(key)
                                {
                                    let ty = fx.subtype(&ind)?;
                                    let obj = fx.constant(Some(&ty), &init)?;
                                    e.insert(obj);
                                }
                            }
                        }
                        Ok(())
                    });
                    self.cx.scope = saved;
                    done?;
                }
                maps
            }
            Some((file, ind, component, cfile)) => {
                // The instance gives the generics and ports of the component; the binding
                // gives those of the entity, written with the names of the component.
                let given = self.associate(n, &component, cfile, name)?;
                let saved = self.cx.scope.clone();
                self.interface(&component, cfile, &given, true)?;
                let mut maps = self.in_file(file, |fx| fx.associate(&ind, &entity, efile, name));
                self.cx.scope = saved;
                // An aspect that the binding leaves out: each formal takes the one of the
                // same name.
                if let Ok(maps) = &mut maps {
                    for (i, aspect) in [K::GENERIC_MAP_ASPECT, K::PORT_MAP_ASPECT]
                        .iter()
                        .enumerate()
                    {
                        if !ind.children().any(|c| c.kind() == *aspect) {
                            maps[i] = given[i].clone();
                        }
                    }
                }
                maps?
            }
        };
        let [generics, ports] = maps;
        self.cx.next_config = config;
        instance(self.cx, ent, arch, path, generics, ports, HashMap::new())
    }

    /// What the generic map and the port map of `n` give to the generics and ports that
    /// `entity` (an entity or a component, in the file `efile`) declares.
    fn associate(
        &mut self,
        n: &SyntaxNode,
        entity: &SyntaxNode,
        efile: FileId,
        name: &str,
    ) -> R<[HashMap<String, Obj>; 2]> {
        let formals = |clause: K| -> Vec<String> {
            let decls = child(entity, clause)
                .into_iter()
                .flat_map(|c| c.descendants().filter(|d| d.kind() == K::IDENT_LIST));
            decls
                .flat_map(|l| idents(&l))
                .map(|t| identifier_key(t.text()))
                .collect()
        };
        // The generics that are types, subprograms and packages: read where they are used.
        let kinds = [
            K::INTERFACE_TYPE_DECL,
            K::INTERFACE_SUBPROGRAM_DECL,
            K::INTERFACE_PACKAGE_DECL,
        ];
        let others: Vec<String> = child(entity, K::GENERIC_CLAUSE)
            .iter()
            .flat_map(|c| c.descendants().filter(|d| kinds.contains(&d.kind())))
            .filter_map(|d| {
                let name = [K::IDENT, K::EXT_IDENT, K::STRING_LITERAL];
                let mut all = d.descendants_with_tokens().filter_map(|e| e.into_token());
                all.find(|t| name.contains(&t.kind()))
            })
            .map(|t| identifier_key(t.text()))
            .collect();
        let path = format!("{}/{name}", self.cx.path);
        let mut maps = [HashMap::new(), HashMap::new()];
        for (i, (aspect, clause)) in [
            (K::GENERIC_MAP_ASPECT, K::GENERIC_CLAUSE),
            (K::PORT_MAP_ASPECT, K::PORT_CLAUSE),
        ]
        .into_iter()
        .enumerate()
        {
            let names = formals(clause);
            let elements = child(n, aspect)
                .and_then(|a| child(&a, K::ASSOCIATION_LIST))
                .into_iter()
                .flat_map(|l| l.children());
            for (pos, el) in elements.enumerate() {
                if let (1, true, Some(f)) = (
                    i,
                    has(&el, K::ARROW),
                    el.children().next().filter(|f| f.kind() == K::CALL_EXPR),
                ) {
                    // `to_bit(q) => s`: a conversion, when the name called is not a port.
                    let head = identifier_key(&first_name(&f).text().to_string());
                    if names.contains(&head) {
                        self.partial(&el, &f, entity, efile, &path, name, &mut maps)?;
                    } else {
                        self.converted(&el, &f, entity, efile, &path, name, &mut maps)?;
                    }
                    continue;
                }
                if i == 0
                    && let Some(f) = el.children().next().filter(|f| f.kind() == K::CALL_EXPR)
                    && has(&el, K::ARROW)
                {
                    self.partial_generic(&el, &f, entity, efile, name, &mut maps)?;
                    continue;
                }
                let formal = match has(&el, K::ARROW) {
                    true => {
                        let f = el.children().next().filter(|f| f.kind() == K::NAME);
                        let Some(f) = f else {
                            return self.unsupported(&el, "a formal that is not a simple name");
                        };
                        identifier_key(&f.text().to_string())
                    }
                    false => names
                        .get(pos)
                        .cloned()
                        .ok_or_else(|| self.loc_text(&el) + ": too many associations")?,
                };
                if has(&el, K::OPEN_KW) || others.contains(&formal) {
                    continue;
                }
                // `-G` wins over the generic map.
                let full = format!("{path}/{formal}");
                if i == 0
                    && [&full, &formal]
                        .into_iter()
                        .any(|k| self.cx.forced.contains(k))
                {
                    continue;
                }
                let Some(actual) = el.children().last() else {
                    return self.err(&el, "association without an actual");
                };
                // shortcut: a package given to a generic package (`fixed_pkg => ieee.fixed_pkg`)
                // is not kept: its names go to the instance that `instance_for` finds, which
                // is this one unless the design has several; keep it when one does.
                if (self.target(&actual)).is_some_and(|(_, d)| {
                    matches!(d.kind, DeclKind::Package | DeclKind::PackageInstance)
                }) {
                    continue;
                }
                let is_signal = self.names_signal(&actual) && actual.kind() != K::BINARY_EXPR;
                let obj = if i == 1
                    && is_signal
                    && matches!(actual.kind(), K::NAME | K::SELECTED_NAME | K::CALL_EXPR)
                {
                    let (p, net) = self.signal(&actual)?;
                    let V::K(off) = p.noff else {
                        return self.unsupported(&actual, "a port actual indexed by a signal");
                    };
                    Obj::Sig {
                        net,
                        off: off as u32,
                        ty: p.ty,
                    }
                } else if i == 0 {
                    let want = if needs_ctx(&actual) {
                        Some(self.formal_ty(entity, efile, &formal, &maps[0], name)?)
                    } else {
                        None
                    };
                    self.constant(want.as_ref(), &actual)?
                } else {
                    // An expression as actual: a signal driven by an implied process.
                    let decls = entity
                        .descendants()
                        .filter(|c| c.kind() == K::INTERFACE_OBJECT_DECL);
                    let outward = |c: &SyntaxNode| {
                        has(c, K::OUT_KW) || has(c, K::INOUT_KW) || has(c, K::BUFFER_KW)
                    };
                    if decls.into_iter().any(|c| {
                        outward(&c)
                            && child(&c, K::IDENT_LIST)
                                .iter()
                                .flat_map(idents)
                                .any(|t| identifier_key(t.text()) == formal)
                    }) {
                        return self.err(&actual, &format!("the port `{formal}` is an output: it needs a signal, not an expression"));
                    }
                    let want = if needs_ctx(&actual) {
                        Some(self.formal_ty(entity, efile, &formal, &maps[0], name)?)
                    } else {
                        None
                    };
                    let mark = self.reads.len();
                    let (ty, _) = self.expr(&actual, want.as_ref())?;
                    self.reads.truncate(mark);
                    let net = self.cx.new_net(format!("{path}/{formal}"), &ty)?;
                    let target = Obj::Sig {
                        net,
                        off: 0,
                        ty: ty.clone(),
                    };
                    process(self.cx, &format!("{name}/{formal}"), |fx, start| {
                        fx.jump_to_new(start);
                        let value = fx.expr(&actual, Some(&ty))?;
                        let cur = fx.cx.k.nets[net as usize].cur as i64;
                        let p = Place {
                            sig: Some(net),
                            addr: V::K(cur),
                            noff: V::K(0),
                            ty: ty.clone(),
                            konst: None,
                            fixed: (0, ty.extent()),
                            frozen: false,
                        };
                        fx.assign(&actual, &p, value, V::K(0), 0)?;
                        let reads = std::mem::take(&mut fx.reads);
                        fx.wait(Some(reads), None, V::K(-1))
                    })?;
                    target
                };
                maps[i].insert(formal, obj);
            }
        }
        Ok(maps)
    }

    /// Makes the generics and ports of a component known by what an instance gave them.
    fn interface(
        &mut self,
        component: &SyntaxNode,
        file: FileId,
        given: &[HashMap<String, Obj>; 2],
        open_ports: bool,
    ) -> R<()> {
        self.in_file(file, |fx| {
            for decl in component
                .descendants()
                .filter(|d| d.kind() == K::INTERFACE_OBJECT_DECL)
            {
                for id in child(&decl, K::IDENT_LIST).iter().flat_map(idents) {
                    let d = fx.decl_at(&id)?;
                    let key = identifier_key(id.text());
                    let obj = match (
                        given[0].get(&*key).or(given[1].get(&*key)),
                        after(&decl, K::COLON_EQ),
                    ) {
                        (Some(obj), _) => obj.clone(),
                        // A generic left to its default.
                        (None, Some(init))
                            if !decl.ancestors().any(|a| a.kind() == K::PORT_CLAUSE) =>
                        {
                            let ind = child(&decl, K::SUBTYPE_INDICATION)
                                .ok_or("internal: interface without a subtype")?;
                            let ty = fx.subtype(&ind)?;
                            fx.constant(Some(&ty), &init)?
                        }
                        // A port that the instance leaves open: a signal of its own, for
                        // the port map of a binding to connect.
                        (None, init) if open_ports => {
                            let ind = child(&decl, K::SUBTYPE_INDICATION)
                                .ok_or("internal: interface without a subtype")?;
                            let ty = fx.subtype(&ind)?;
                            if !ty.constrained() {
                                continue;
                            }
                            let net = fx.cx.new_net(format!("{}/{key}", fx.cx.path), &ty)?;
                            if let Some(init) = &init {
                                fx.init_net(net, &ty, init)?;
                            }
                            Obj::Sig { net, off: 0, ty }
                        }
                        _ => continue,
                    };
                    fx.cx.scope.insert(d, obj);
                }
            }
            Ok(())
        })
    }

    /// What configures the instance `label` of `component`: a specification in the
    /// architecture (`for u1 : c use entity work.e(a);`) or the configuration in force.
    /// `Some(None)` is `use open`.
    fn binding(
        &mut self,
        n: &SyntaxNode,
        label: &str,
        component: &str,
    ) -> R<Option<Option<Binding>>> {
        let file = self.cx.file;
        let mut found: Vec<(FileId, SyntaxNode)> = n
            .ancestors()
            .flat_map(|a| a.children().filter(|c| c.kind() == K::CONFIGURATION_SPEC))
            .map(|c| (file, c))
            .collect();
        if let Some((file, block)) = self.cx.config.clone() {
            // shortcut: the configurations of every generate block of the architecture
            // count, whatever block the instance is in; tell them apart by label and
            // index when a design configures two instances of one label differently.
            let inside = block.descendants().filter(|c| {
                c.kind() == K::COMPONENT_CONFIGURATION
                    && !(c.ancestors().skip(1))
                        .take_while(|a| *a != block)
                        .any(|a| a.kind() == K::COMPONENT_CONFIGURATION)
            });
            found.extend(inside.map(|c| (file, c)));
        }
        let of_component = |c: &SyntaxNode| {
            (child(c, K::NAME).or(child(c, K::SELECTED_NAME)))
                .as_ref()
                .and_then(last_ident)
                .is_some_and(|t| identifier_key(t.text()) == component)
        };
        let named = |c: &SyntaxNode| {
            (child(c, K::IDENT_LIST).iter().flat_map(idents))
                .any(|t| identifier_key(t.text()) == label)
        };
        found.retain(|(_, c)| of_component(c));
        // The one that names the instance, before `others` and `all`.
        let rest = |c: &SyntaxNode| has(c, K::OTHERS_KW) || has(c, K::ALL_KW);
        let Some((file, spec)) = (found.iter().find(|(_, c)| named(c)))
            .or(found.iter().find(|(_, c)| rest(c)))
            .cloned()
        else {
            return Ok(None);
        };
        let nested = child(&spec, K::BLOCK_CONFIGURATION);
        let ind = child(&spec, K::BINDING_INDICATION);
        let has_in = |k: K| ind.as_ref().is_some_and(|i| has(i, k));
        if has_in(K::OPEN_KW) {
            return Ok(Some(None));
        }
        let aspect =
            |c: &SyntaxNode| matches!(c.kind(), K::GENERIC_MAP_ASPECT | K::PORT_MAP_ASPECT);
        let maps = ind.clone().filter(|i| i.children().any(|c| aspect(&c)));
        let unit = (ind.iter().flat_map(|i| i.children())).find(|c| !aspect(c));
        let (unit, arch) = match unit {
            Some(u) if u.kind() == K::CALL_EXPR => (
                u.children().next(),
                args(&u)
                    .first()
                    .map(|a| identifier_key(&a.text().to_string()).to_string()),
            ),
            u => (u, None),
        };
        let name = unit.as_ref().and_then(last_ident);
        let name = name.map(|t| identifier_key(t.text()).to_string());
        let mut bound = match (unit, name) {
            (Some(_), Some(name)) if has_in(K::CONFIGURATION_KW) => self.cx.configuration(&name)?,
            (Some(unit), Some(name)) => {
                let target = self.in_file(file, |fx| Ok(fx.target(&unit)))?;
                let ent = match target {
                    Some((d, decl)) if decl.kind == DeclKind::Entity => Some(d.unit),
                    _ => self.cx.find_entity(&name),
                };
                let Some(ent) = ent else {
                    return self.in_file(file, |fx| fx.err(&unit, "no such entity"));
                };
                Binding {
                    ent,
                    arch,
                    config: None,
                    maps: None,
                }
            }
            // Only `for u1 : c for a ... end for; end for;`: the default entity.
            _ => {
                let ent = self.cx.find_entity(component);
                let ent = ent.ok_or_else(|| format!("no entity found for `{component}`"))?;
                Binding {
                    ent,
                    arch: None,
                    config: None,
                    maps: None,
                }
            }
        };
        if let Some(block) = nested {
            let arch = block.children().next().as_ref().and_then(last_ident);
            bound.arch = arch.map(|t| identifier_key(t.text()).to_string());
            bound.config = Some((file, block));
        }
        bound.maps = maps.map(|m| (file, m));
        Ok(Some(Some(bound)))
    }

    /// A Verilog module instantiated from VHDL: generics are its parameters, and the signals
    /// of the port map are its ports.
    fn instantiate_verilog(&mut self, n: &SyntaxNode, name: &str, module: &str) -> R<()> {
        let (mut params, mut conns) = (HashMap::new(), HashMap::new());
        for aspect in [K::GENERIC_MAP_ASPECT, K::PORT_MAP_ASPECT] {
            for el in child(n, aspect)
                .and_then(|a| child(&a, K::ASSOCIATION_LIST))
                .into_iter()
                .flat_map(|l| l.children())
            {
                let formal = el
                    .children()
                    .next()
                    .filter(|f| f.kind() == K::NAME && has(&el, K::ARROW));
                // shortcut: by name only, as the order of a module's ports is not looked up; add when needed.
                let Some(formal) = formal else {
                    return self
                        .unsupported(&el, "an association by position with a Verilog module");
                };
                let formal = identifier_key(&formal.text().to_string());
                if has(&el, K::OPEN_KW) {
                    continue;
                }
                let Some(actual) = el.children().last() else {
                    return self.err(&el, "association without an actual");
                };
                if aspect == K::GENERIC_MAP_ASPECT {
                    params.insert(formal, self.kint(&actual)?);
                    continue;
                }
                let is_signal = matches!(actual.kind(), K::NAME | K::SELECTED_NAME | K::CALL_EXPR);
                // shortcut: a signal or a part of one; give expressions a net of their own as for entities when needed.
                let (p, net) = if is_signal {
                    self.signal(&actual)?
                } else {
                    return self.unsupported(&actual, "an expression connected to a Verilog port");
                };
                let V::K(off) = p.noff else {
                    return self.unsupported(&actual, "a port actual indexed by a signal");
                };
                if !matches!(
                    self.cx.cls(&p.ty),
                    Cls::Logic | Cls::LVec | Cls::Uns | Cls::Sgn
                ) {
                    return self.unsupported(
                        &actual,
                        "connecting a Verilog port to a signal that is not std_logic based",
                    );
                }
                conns.insert(formal, vl::Sig::port(net, off as u32, p.ty.size()));
            }
        }
        let path = format!("{}/{name}", self.cx.path);
        vl::instance(self.cx, module, path, &params, &conns)
            .map_err(|e| format!("{e}\n  instantiated at {}", self.loc_text(n)))
    }

    /// The clock edge a process waits for, when running it at any other event of
    /// the clock could do nothing: its body is `if rising_edge(clk) then ... end if;`,
    /// or that with a first branch that only assigns constants (an asynchronous reset).
    fn clock_edge(&mut self, process: &SyntaxNode) -> Option<(u32, u32, bool)> {
        let body: Vec<SyntaxNode> = process
            .children_with_tokens()
            .skip_while(|e| e.kind() != K::BEGIN_KW)
            .filter_map(|e| e.into_node())
            .collect();
        let [stmt] = body.as_slice() else { return None };
        if stmt.kind() != K::IF_STMT || has(stmt, K::ELSE_KW) {
            return None;
        }
        // Conditions and the statements of each branch.
        let mut branches: Vec<(SyntaxNode, Vec<SyntaxNode>)> = vec![];
        for c in parts(stmt) {
            match c.prev_sibling_or_token().and_then(prev_token_kind) {
                Some(K::IF_KW | K::ELSIF_KW) => branches.push((c, vec![])),
                _ => branches.last_mut()?.1.push(c),
            }
        }
        // Only declarations whose value cannot change while the simulation runs.
        let fixed = |fx: &Self, t: &SyntaxToken| {
            let kinds = fx
                .targets(t)
                .into_iter()
                .filter_map(|d| fx.cx.an.decl(d))
                .map(|d| d.kind);
            let ok = |k| {
                matches!(
                    k,
                    DeclKind::Constant
                        | DeclKind::Generic { .. }
                        | DeclKind::EnumLiteral
                        | DeclKind::Type
                        | DeclKind::Subtype
                        | DeclKind::GenerateParameter
                )
            };
            kinds.into_iter().all(ok)
        };
        let reset_ok = |fx: &Self, s: &SyntaxNode| {
            let all = s
                .descendants_with_tokens()
                .filter_map(|e| e.into_token())
                .filter(|t| matches!(t.kind(), K::IDENT | K::EXT_IDENT));
            s.kind() == K::SIGNAL_ASSIGN_STMT
                && child(s, K::WAVEFORM).is_some()
                && !s.text().to_string().to_ascii_lowercase().contains("after")
                && all.skip(1).all(|t| fixed(fx, &t))
        };
        let (cond, clocked) = match branches.as_slice() {
            [(cond, _)] => (cond.clone(), true),
            [(_, reset), (cond, _)] => (cond.clone(), reset.iter().all(|s| reset_ok(self, s))),
            _ => return None,
        };
        // `rising_edge(clk)`, possibly `and`ed with an enable.
        let mut call = cond;
        loop {
            call = match call.kind() {
                K::PAREN_EXPR => call.children().next()?,
                K::BINARY_EXPR if has(&call, K::AND_KW) => call
                    .children()
                    .find(|c| c.text().to_string().to_ascii_lowercase().contains("_edge"))?,
                _ => break,
            };
        }
        let name = last_ident(
            &call
                .children()
                .next()
                .filter(|_| call.kind() == K::CALL_EXPR)?,
        )
        .map(|t| identifier_key(t.text()))?;
        let rising = match name.as_str() {
            "rising_edge" => true,
            "falling_edge" => false,
            _ => return None,
        };
        let [clk] = args(&call).try_into().ok()?;
        let p = self.place(&clk).ok()?;
        // The reset condition must not look at the clock.
        if branches.len() == 2
            && branches[0]
                .0
                .text()
                .to_string()
                .to_ascii_lowercase()
                .contains(&clk.text().to_string().to_ascii_lowercase())
        {
            return None;
        }
        match (clocked, p.sig, p.noff, self.cx.cls(&p.ty)) {
            (true, Some(net), V::K(off), Cls::Logic) => Some((net, off as u32, rising)),
            _ => None,
        }
    }

    /// `g(2) => v`: one element of an array generic that is given piece by piece.
    // shortcut: one index of a constrained array; a slice or a record element is refused,
    // upgrade when a design needs one.
    fn partial_generic(
        &mut self,
        el: &SyntaxNode,
        formal: &SyntaxNode,
        entity: &SyntaxNode,
        efile: FileId,
        name: &str,
        maps: &mut [HashMap<String, Obj>; 2],
    ) -> R<()> {
        let key = identifier_key(&first_name(formal).text().to_string());
        let (addr, ty) = match maps[0].get(&*key) {
            Some(Obj::Mem(addr, ty)) => (*addr, ty.clone()),
            _ => {
                let ty = self.formal_ty(entity, efile, &key, &maps[0], name)?;
                if !ty.constrained() || ty.dynamic() {
                    return self.unsupported(
                        el,
                        "a generic of an unconstrained type associated piece by piece",
                    );
                }
                let addr = self.cx.k.alloc(ty.size().max(1) as usize) as usize;
                maps[0].insert(key.to_string(), Obj::Mem(addr, ty.clone()));
                (addr, ty)
            }
        };
        let (Ty::Arr(a), [index]) = (&ty, &elements(formal)[..]) else {
            return self.unsupported(
                el,
                "a generic associated piece by piece other than by one index",
            );
        };
        let Some(actual) = el.children().last() else {
            return self.err(el, "association without an actual");
        };
        let index = &index.children().last().unwrap_or_else(|| index.clone());
        let k = self.kindex(index, a)?;
        let pos = if a.down { a.left - k } else { k - a.left };
        if pos < 0 || pos >= a.len as i64 {
            return self.err(index, &format!("index {k} is outside the range of `{key}`"));
        }
        let to = (addr + pos as usize * a.elem.size() as usize) as *mut u8;
        // SAFETY: `to` is inside the memory just reserved for the generic (the index was
        // checked), and a constant in memory holds a whole value of its type.
        unsafe {
            match self.constant(Some(&a.elem), &actual)? {
                Obj::Const(v, _) => std::ptr::copy_nonoverlapping(
                    v.to_le_bytes().as_ptr(),
                    to,
                    a.elem.size() as usize,
                ),
                Obj::Mem(from, _) => {
                    std::ptr::copy_nonoverlapping(from as *const u8, to, a.elem.size() as usize)
                }
                _ => return self.unsupported(&actual, "this actual for one element of a generic"),
            }
        }
        Ok(())
    }

    /// A port associated piece by piece: `data(7 downto 0) => a, data(8) => b`.
    /// The port is a signal of its own, and each piece is copied by an implied process.
    // shortcut: the copy costs a delta cycle that a direct connection does not have; connect
    // the pieces as one net when a design depends on the delta at which such a port changes.
    #[allow(clippy::too_many_arguments)]
    fn partial(
        &mut self,
        el: &SyntaxNode,
        formal: &SyntaxNode,
        entity: &SyntaxNode,
        efile: FileId,
        path: &str,
        name: &str,
        maps: &mut [HashMap<String, Obj>; 2],
    ) -> R<()> {
        let head = first_name(formal);
        let key = identifier_key(&head.text().to_string());
        let Some((d, _)) = self.target(&head) else {
            return self.unsupported(el, "this formal");
        };
        let Some(actual) = el.children().last() else {
            return self.err(el, "association without an actual");
        };
        let port = match maps[1].get(&*key) {
            Some(port) => port.clone(),
            None => {
                let ty = self.formal_ty(entity, efile, &key, &maps[0], name)?;
                if !ty.constrained() {
                    return self.unsupported(
                        el,
                        "a port of an unconstrained type associated piece by piece",
                    );
                }
                let port = Obj::Sig {
                    net: self.cx.new_net(format!("{path}/{key}"), &ty)?,
                    off: 0,
                    ty,
                };
                maps[1].insert(key.to_string(), port.clone());
                port
            }
        };
        let decls = entity
            .descendants()
            .filter(|c| c.kind() == K::INTERFACE_OBJECT_DECL);
        let decl = decls.into_iter().find(|c| {
            child(c, K::IDENT_LIST)
                .iter()
                .flat_map(idents)
                .any(|t| identifier_key(t.text()) == key)
        });
        let Some(decl) = decl else {
            return self.err(el, &format!("entity has no port `{key}`"));
        };
        if has(&decl, K::INOUT_KW) {
            return self.unsupported(el, "an inout port associated piece by piece");
        }
        let (from, to) = if has(&decl, K::OUT_KW) || has(&decl, K::BUFFER_KW) {
            (formal.clone(), actual)
        } else {
            (actual, formal.clone())
        };
        let shadowed = self.cx.scope.insert(d, port);
        let label = format!(
            "{name}/{}",
            formal
                .text()
                .to_string()
                .split_whitespace()
                .collect::<String>()
        );
        let done = process(self.cx, &label, |fx, start| {
            fx.jump_to_new(start);
            let target = fx.place(&to)?;
            fx.reads.clear();
            let value = fx.expr(&from, Some(&target.ty))?;
            fx.assign(&to, &target, value, V::K(0), 0)?;
            let reads = std::mem::take(&mut fx.reads);
            fx.wait(Some(reads), None, V::K(-1))
        });
        match shadowed {
            Some(obj) => self.cx.scope.insert(d, obj),
            None => self.cx.scope.remove(&d),
        };
        done
    }

    /// A port whose formal is converted: `to_bit(q) => s`, `f(io) => g(s)`.
    /// The port is a signal of its own, and an implied process gives its converted value to
    /// the actual. An `inout` port is two signals: what the instance drives, and what it sees.
    // shortcut: each conversion costs a delta cycle, as in `partial`.
    #[allow(clippy::too_many_arguments)]
    fn converted(
        &mut self,
        el: &SyntaxNode,
        formal: &SyntaxNode,
        entity: &SyntaxNode,
        efile: FileId,
        path: &str,
        name: &str,
        maps: &mut [HashMap<String, Obj>; 2],
    ) -> R<()> {
        let [inner] = &args(formal)[..] else {
            return self.unsupported(el, "this formal");
        };
        let key = identifier_key(&inner.text().to_string());
        let Some((d, _)) = self.target(inner) else {
            return self.unsupported(el, "this formal");
        };
        let Some(actual) = el.children().last() else {
            return self.err(el, "association without an actual");
        };
        let ty = self.formal_ty(entity, efile, &key, &maps[0], name)?;
        if !ty.constrained() {
            return self.unsupported(el, "a conversion on a port of an unconstrained type");
        }
        let decls = entity
            .descendants()
            .filter(|c| c.kind() == K::INTERFACE_OBJECT_DECL);
        let decl = decls.into_iter().find(|c| {
            child(c, K::IDENT_LIST)
                .iter()
                .flat_map(idents)
                .any(|t| identifier_key(t.text()) == key)
        });
        let Some(decl) = decl else {
            return self.err(el, &format!("entity has no port `{key}`"));
        };
        let inout = has(&decl, K::INOUT_KW);
        if !inout && !has(&decl, K::OUT_KW) && !has(&decl, K::BUFFER_KW) {
            return self.err(el, "a conversion on the formal needs an output port");
        }
        let signal = |cx: &mut Cx, name: String| -> R<Obj> {
            Ok(Obj::Sig {
                net: cx.new_net(name, &ty)?,
                off: 0,
                ty: ty.clone(),
            })
        };
        let port = signal(self.cx, format!("{path}/{key}"))?;
        let mut copies = vec![];
        let driven = if inout {
            // What the instance sees is the actual; what it drives goes out converted.
            copies.push((actual.clone(), inner.clone(), port.clone()));
            signal(self.cx, format!("{path}/{key}:out"))?
        } else {
            port.clone()
        };
        // `f(io) => g(s)`: the port's value goes to `s`, which `g` reads.
        let outer = match &args(&actual)[..] {
            [s] if actual.kind() == K::CALL_EXPR && !self.names_signal(&actual) => s.clone(),
            _ => actual,
        };
        copies.push((formal.clone(), outer, driven.clone()));
        for (from, to, obj) in copies {
            let shadowed = self.cx.scope.insert(d, obj);
            let done = process(self.cx, &format!("{name}/{key}"), |fx, start| {
                fx.jump_to_new(start);
                let target = fx.place(&to)?;
                fx.reads.clear();
                let value = fx.expr(&from, Some(&target.ty))?;
                fx.assign(&to, &target, value, V::K(0), 0)?;
                let reads = std::mem::take(&mut fx.reads);
                fx.wait(Some(reads), None, V::K(-1))
            });
            match shadowed {
                Some(obj) => self.cx.scope.insert(d, obj),
                None => self.cx.scope.remove(&d),
            };
            done?;
        }
        if let (Obj::Sig { net: seen, .. }, Obj::Sig { net, .. }) = (&port, &driven)
            && seen != net
        {
            self.cx.split.insert(*seen, *net);
        }
        maps[1].insert(key, port);
        Ok(())
    }

    /// The type of a generic or port of an entity being instantiated, given the generics bound so far.
    fn formal_ty(
        &mut self,
        entity: &SyntaxNode,
        file: FileId,
        key: &str,
        generics: &HashMap<String, Obj>,
        instance: &str,
    ) -> R<Ty> {
        let path = format!("{}/{instance}", self.cx.path);
        let saved = self.cx.scope.clone();
        let ty = self.in_file(file, |fx| {
            let mut found = None;
            for decl in entity
                .descendants()
                .filter(|d| d.kind() == K::INTERFACE_OBJECT_DECL)
            {
                for id in child(&decl, K::IDENT_LIST).iter().flat_map(idents) {
                    let name = identifier_key(id.text());
                    let d = fx.decl_at(&id)?;
                    let generic = fx
                        .cx
                        .an
                        .decl(d)
                        .is_some_and(|x| matches!(x.kind, DeclKind::Generic { .. }));
                    let given = generic.then(|| fx.cx.given_at(&path, &name)).flatten();
                    if let Some(obj) = generics.get(&*name) {
                        fx.cx.scope.insert(d, obj.clone());
                    } else if let (Some(text), Some(ind)) =
                        (given, child(&decl, K::SUBTYPE_INDICATION))
                    {
                        // As the instance will take it: the value that `-g` gives.
                        let ty = fx.subtype(&ind)?;
                        let value = fx.given(&ty, &text)?;
                        let obj = fx.bind(&decl, &name, &ty, value, false)?;
                        fx.cx.scope.insert(d, obj);
                    } else if let (true, Some(init), Some(ind)) = (
                        generic,
                        after(&decl, K::COLON_EQ),
                        child(&decl, K::SUBTYPE_INDICATION),
                    ) {
                        // A generic left to its default may size a later generic or port.
                        let ty = fx.subtype(&ind)?;
                        let obj = fx.constant(Some(&ty), &init)?;
                        fx.cx.scope.insert(d, obj);
                    }
                    if *name == *key {
                        found = child(&decl, K::SUBTYPE_INDICATION);
                    }
                }
            }
            match found {
                Some(ind) => fx.subtype(&ind),
                None => Err(format!(
                    "{}: entity has no generic or port `{key}`",
                    fx.cx.path
                )),
            }
        });
        self.cx.scope = saved;
        ty
    }

    // Sequential statements.

    fn stmts(&mut self, nodes: impl Iterator<Item = SyntaxNode>) -> R<()> {
        for s in nodes {
            self.stmt(&s)?;
        }
        // The body of a loop or of a `case` alternative: what comes after may still run.
        self.dead = false;
        Ok(())
    }

    fn stmt(&mut self, n: &SyntaxNode) -> R<()> {
        if self.dead {
            return Ok(());
        }
        let done = self.statement(n);
        // Only a `return`, or an `if` decided now around one, ends what follows for sure.
        if !matches!(n.kind(), K::RETURN_STMT | K::IF_STMT | K::CASE_STMT) {
            self.dead = false;
        }
        // What the statement took for values whose size the code computed.
        if self.frames.is_empty() && std::mem::take(&mut self.temps) {
            self.call(rt::rt_tmp_free as *const () as usize, &[]);
        }
        done
    }

    fn statement(&mut self, n: &SyntaxNode) -> R<()> {
        self.set_loc(n);
        self.breakable(self.loc);
        match n.kind() {
            K::NULL_STMT => Ok(()),
            K::SIGNAL_ASSIGN_STMT => {
                let Some(target) = parts(n).next() else {
                    return self.err(n, "assignment without a target");
                };
                let transport = n
                    .descendants()
                    .any(|d| d.kind() == K::DELAY_MECHANISM && has(&d, K::TRANSPORT_KW))
                    as i64;
                if target.kind() == K::AGGREGATE {
                    // `(a, b) <= v after 1 ns;`: each signal takes its elements.
                    let Some(w) = child(n, K::WAVEFORM) else {
                        return self.unsupported(n, "a condition on an aggregate target");
                    };
                    let elements = w.children().filter(|c| c.kind() == K::WAVEFORM_ELEMENT);
                    for (i, el) in elements.enumerate() {
                        let Some(value) = el.children().next() else {
                            continue;
                        };
                        let delay = match after(&el, K::AFTER_KW) {
                            Some(d) => match self.expr(&d, None)? {
                                (Ty::Time(..), v) => v,
                                _ => return self.err(&d, "expected a time"),
                            },
                            None => V::K(0),
                        };
                        let flags = transport | ((i > 0) as i64) << 1;
                        self.spread(n, &target, &value, Some((delay, flags)))?;
                    }
                    return Ok(());
                }
                let p = self.place(&target)?;
                if let Some(w) = child(n, K::WAVEFORM) {
                    return self.waveform(&p, &w, transport);
                }
                let Some(cw) = child(n, K::CONDITIONAL_WAVEFORMS) else {
                    return self.unsupported(n, "this form of assignment");
                };
                // Waveforms and conditions alternate; a last waveform without condition is the `else`.
                let items: Vec<SyntaxNode> = cw.children().collect();
                let end = self.b.create_block();
                for pair in items.chunks(2) {
                    if let [w, c] = pair {
                        let (then, other) = (self.b.create_block(), self.b.create_block());
                        let c = self.cond(c)?;
                        self.branch(c, then, other);
                        self.b.switch_to_block(then);
                        self.waveform(&p, w, transport)?;
                        self.b.ins().jump(end, &[]);
                        self.b.switch_to_block(other);
                    } else {
                        self.waveform(&p, &pair[0], transport)?;
                    }
                }
                self.jump_to_new(end);
                Ok(())
            }
            K::SELECTED_ASSIGN_STMT => {
                let (Some(selector), Some(target), Some(sw)) = (
                    parts(n).next(),
                    parts(n).nth(1),
                    child(n, K::SELECTED_WAVEFORMS),
                ) else {
                    return self.err(n, "malformed selected assignment");
                };
                let (sty, sv) = self.expr(&selector, None)?;
                let p = self.place(&target)?;
                let transport = n
                    .descendants()
                    .any(|d| d.kind() == K::DELAY_MECHANISM && has(&d, K::TRANSPORT_KW))
                    as i64;
                let end = self.b.create_block();
                let items: Vec<SyntaxNode> = sw.children().collect();
                for pair in items.chunks(2) {
                    let [w, c] = pair else {
                        return self.err(n, "malformed selected assignment");
                    };
                    let (body, next) = (self.b.create_block(), self.b.create_block());
                    self.choices(&sty, sv, c, body, next)?;
                    self.b.switch_to_block(body);
                    self.waveform(&p, w, transport)?;
                    self.b.ins().jump(end, &[]);
                    self.b.switch_to_block(next);
                }
                self.jump_to_new(end);
                Ok(())
            }
            K::VARIABLE_ASSIGN_STMT => {
                let (Some(target), Some(value)) = (parts(n).next(), after(n, K::COLON_EQ)) else {
                    return self.err(n, "malformed assignment");
                };
                if target.kind() == K::AGGREGATE {
                    return self.spread(n, &target, &value, None);
                }
                let p = self.place(&target)?;
                if p.sig.is_some() || p.konst.is_some() {
                    return self.err(n, &format!("`{}` is not a variable", target.text()));
                }
                let assign = |fx: &mut Self, value: &SyntaxNode| -> R<()> {
                    let (ty, v) = fx.expr(value, Some(&p.ty))?;
                    fx.same_size(n, &ty, &p.ty)?;
                    fx.in_range(&p.ty, Some(value), &ty, v);
                    fx.store(p.addr, 0, &p.ty, v);
                    Ok(())
                };
                if value.kind() != K::CONDITIONAL_EXPR {
                    return assign(self, &value);
                }
                // `v := a when c else b`: values and conditions alternate, as the waveforms
                // of a conditional signal assignment.
                let items: Vec<SyntaxNode> = value.children().collect();
                let end = self.b.create_block();
                for pair in items.chunks(2) {
                    if let [value, c] = pair {
                        let (then, other) = (self.b.create_block(), self.b.create_block());
                        let c = self.cond(c)?;
                        self.branch(c, then, other);
                        self.b.switch_to_block(then);
                        assign(self, value)?;
                        self.b.ins().jump(end, &[]);
                        self.b.switch_to_block(other);
                    } else {
                        assign(self, &pair[0])?;
                    }
                }
                self.jump_to_new(end);
                Ok(())
            }
            K::IF_STMT => {
                // A condition known now (a generic, say) leaves only the branch that is taken.
                let end = self.b.create_block();
                let mut other: Option<Block> = None;
                let (mut live, mut decided, mut open) = (true, false, true);
                // A condition that the code tests: a `return` in a branch ends that branch only.
                let mut tested = false;
                for el in n.children_with_tokens() {
                    match (el.kind(), el.as_node()) {
                        (K::LABEL, _) => {}
                        (K::ELSIF_KW | K::ELSE_KW, _) => {
                            if open && live {
                                self.b.ins().jump(end, &[]);
                                open = false;
                            }
                            if let Some(o) = other.take() {
                                self.b.switch_to_block(o);
                                open = true;
                            }
                            self.dead &= !tested;
                            live = !decided;
                        }
                        // The node after `if` or `elsif` is the condition.
                        (_, Some(c))
                            if c.prev_sibling_or_token()
                                .and_then(prev_token_kind)
                                .is_some_and(|k| matches!(k, K::IF_KW | K::ELSIF_KW)) =>
                        {
                            if decided {
                                live = false;
                                continue;
                            }
                            match self.settled(c)? {
                                V::K(0) => live = false,
                                V::K(_) => (live, decided) = (true, true),
                                c => {
                                    let (then, next) =
                                        (self.b.create_block(), self.b.create_block());
                                    self.branch(c, then, next);
                                    self.b.switch_to_block(then);
                                    other = Some(next);
                                    live = true;
                                    tested = true;
                                }
                            }
                        }
                        (_, Some(s)) if live => self.stmt(s)?,
                        _ => {}
                    }
                }
                if open {
                    self.b.ins().jump(end, &[]);
                }
                if let Some(o) = other {
                    self.b.switch_to_block(o);
                    self.b.ins().jump(end, &[]);
                }
                self.dead &= !tested;
                self.b.switch_to_block(end);
                Ok(())
            }
            K::CASE_STMT => {
                let Some(selector) = parts(n).next() else {
                    return self.err(n, "case without a selector");
                };
                let (sty, sv) = self.expr(&selector, None)?;
                // A selector known now (a length, a generic) leaves only its alternative.
                if let (V::K(k), None) = (sv, sty.arr())
                    && let Some(alt) = self.chosen(&sty, k, n)?
                {
                    for s in alt.children().filter(|c| c.kind() != K::CHOICES) {
                        self.stmt(&s)?;
                    }
                    return Ok(());
                }
                let end = self.b.create_block();
                for alt in n.children().filter(|c| c.kind() == K::CASE_ALTERNATIVE) {
                    let Some(choices) = child(&alt, K::CHOICES) else {
                        continue;
                    };
                    let (body, next) = (self.b.create_block(), self.b.create_block());
                    self.choices(&sty, sv, &choices, body, next)?;
                    self.b.switch_to_block(body);
                    self.stmts(alt.children().filter(|c| c.kind() != K::CHOICES))?;
                    self.b.ins().jump(end, &[]);
                    self.b.switch_to_block(next);
                }
                self.jump_to_new(end);
                Ok(())
            }
            K::LOOP_STMT => {
                let (head, body, next, exit) = (
                    self.b.create_block(),
                    self.b.create_block(),
                    self.b.create_block(),
                    self.b.create_block(),
                );
                let int = WORD;
                let mut step = None;
                if let Some(scheme) = child(n, K::FOR_SCHEME) {
                    let (Some(id), Some(range)) =
                        (idents(&scheme).next(), scheme.children().next())
                    else {
                        return self.err(n, "malformed loop");
                    };
                    let (l, down, r) = self.range(&range)?;
                    // The parameter and the bound live in memory: the loop may contain a wait.
                    let (i, last) = (
                        V::K(self.cx.k.alloc(8) as i64),
                        V::K(self.cx.k.alloc(8) as i64),
                    );
                    self.store(i, 0, &int, l);
                    self.store(last, 0, &int, r);
                    let V::K(addr) = i else { unreachable!() };
                    let d = self.decl_at(&id)?;
                    // Over an enumeration: of that type, read from the low byte of the count.
                    let ty = self.range_ty(&range).unwrap_or(int.clone());
                    self.cx.define(d, Obj::Mem(addr as usize, ty), true);
                    self.jump_to_new(head);
                    let (iv, lv) = (self.load_at(i, &int), self.load_at(last, &int));
                    let more = self.ibin(if down { Op::Ge } else { Op::Le }, iv, lv);
                    self.branch(more, body, exit);
                    step = Some((i, if down { -1 } else { 1 }));
                } else {
                    self.jump_to_new(head);
                    match child(n, K::WHILE_SCHEME).and_then(|w| w.children().next()) {
                        Some(c) => {
                            let more = self.cond(&c)?;
                            self.branch(more, body, exit);
                        }
                        None => {
                            self.b.ins().jump(body, &[]);
                        }
                    }
                }
                self.b.switch_to_block(body);
                self.loops.push((label(n), exit, next));
                let result = self.stmts(
                    parts(n).filter(|c| !matches!(c.kind(), K::FOR_SCHEME | K::WHILE_SCHEME)),
                );
                self.loops.pop();
                result?;
                self.jump_to_new(next);
                if let Some((i, by)) = step {
                    let iv = self.load_at(i, &int);
                    let iv = self.ibin(Op::Add, iv, V::K(by));
                    self.store(i, 0, &int, iv);
                }
                self.b.ins().jump(head, &[]);
                self.b.switch_to_block(exit);
                Ok(())
            }
            K::EXIT_STMT | K::NEXT_STMT => {
                let wanted = idents(n).next().map(|t| identifier_key(t.text()));
                let found = self
                    .loops
                    .iter()
                    .rev()
                    .find(|l| wanted.is_none() || l.0 == wanted);
                let Some(&(_, exit, next)) = found else {
                    return self.err(n, "not inside such a loop");
                };
                let target = if n.kind() == K::EXIT_STMT { exit } else { next };
                let cont = self.b.create_block();
                match after(n, K::WHEN_KW) {
                    Some(c) => {
                        let c = self.cond(&c)?;
                        self.branch(c, target, cont);
                    }
                    None => {
                        self.b.ins().jump(target, &[]);
                    }
                }
                self.b.switch_to_block(cont);
                Ok(())
            }
            K::WAIT_STMT => {
                if self.frames.iter().any(|f| f.ret.is_some()) {
                    return self.err(n, "a function cannot wait, also in a procedure it calls");
                }
                let mut sens = None;
                if let Some(list) = child(n, K::SENSITIVITY_LIST) {
                    let mark = self.reads.len();
                    for name in list.children() {
                        self.signal(&name)?;
                    }
                    sens = Some(self.reads.split_off(mark));
                }
                let timeout = match after(n, K::FOR_KW) {
                    Some(t) => match self.expr(&t, None)? {
                        (Ty::Time(..), v) => v,
                        _ => return self.err(&t, "expected a time"),
                    },
                    None => V::K(-1),
                };
                self.wait(sens, after(n, K::UNTIL_KW), timeout)
            }
            K::ASSERT_STMT | K::REPORT_STMT => {
                let (fail, cont) = (self.b.create_block(), self.b.create_block());
                let is_assert = n.kind() == K::ASSERT_STMT;
                if is_assert {
                    let Some(c) = parts(n).next() else {
                        return self.err(n, "assert without a condition");
                    };
                    let c = self.cond(&c)?;
                    self.branch(c, cont, fail);
                    self.b.switch_to_block(fail);
                }
                if let Some(m) = after(n, K::REPORT_KW) {
                    self.msg(&m)?;
                }
                let severity = match after(n, K::SEVERITY_KW) {
                    Some(s) => self.expr(&s, None)?.1,
                    None => V::K(if is_assert { 2 } else { 0 }),
                };
                self.call(
                    rt::rt_report as *const () as usize,
                    &[severity, V::K(self.loc)],
                );
                if is_assert {
                    self.jump_to_new(cont);
                }
                Ok(())
            }
            K::PROCEDURE_CALL_STMT => {
                let Some(callee) = parts(n).next() else {
                    return self.err(n, "call without a name");
                };
                let head = if callee.kind() == K::CALL_EXPR {
                    callee.children().next().unwrap_or(callee.clone())
                } else {
                    callee.clone()
                };
                let mut ids = last_ident(&head)
                    .map(|t| self.targets(&t))
                    .unwrap_or_default();
                // A function of the same profile (`AffirmIf` of OSVVM) is not what a
                // statement calls.
                ids.retain(|d| {
                    self.cx
                        .an
                        .decl(*d)
                        .is_none_or(|x| x.kind != DeclKind::Function)
                });
                let user: Vec<DeclId> = (ids.iter().copied())
                    .filter(|d| self.cx.std_name(*d).is_none())
                    .collect();
                if !user.is_empty() && user.len() == ids.len() {
                    return self.on_object(&head, |fx| {
                        let Some(candidate) = fx.overload(n, &ids, &elements(&callee))? else {
                            return fx.err(n, "no procedure accepts these arguments");
                        };
                        fx.expand(n, candidate).map(|_| ())
                    });
                }
                // A procedure of the packages has the name too (`writeline`): the design's
                // own when its parameters fit the call.
                if !user.is_empty()
                    && let Ok(Some(candidate)) =
                        self.overload_of(n, &user, &elements(&callee), false, true)
                {
                    return self.expand(n, candidate).map(|_| ());
                }
                let name = last_ident(&head)
                    .map(|t| identifier_key(t.text()))
                    .unwrap_or_default();
                if self.textio(n, &name, &args(&callee))? {
                    return Ok(());
                }
                if let ("uniform", [s1, s2, x]) = (name.as_str(), args(&callee).as_slice()) {
                    let places = [self.place(s1)?, self.place(s2)?, self.place(x)?];
                    let int = |t: &Ty| matches!(t, Ty::Int(..));
                    if !int(&places[0].ty) || !int(&places[1].ty) || places[2].ty != REAL {
                        return self.err(n, "`uniform` takes two integer variables and a real one");
                    }
                    let addrs = places.map(|p| p.addr);
                    self.call(rt::rt_uniform as *const () as usize, &addrs);
                    return Ok(());
                }
                if !matches!(name.as_str(), "finish" | "stop") {
                    return self.unsupported(n, &format!("a call to the procedure `{name}`"));
                }
                self.call(rt::rt_finish as *const () as usize, &[]);
                let zero = self.b.ins().iconst(I64, 0);
                self.b.ins().return_(&[zero]);
                let dead = self.b.create_block();
                self.b.switch_to_block(dead);
                Ok(())
            }
            K::RETURN_STMT => {
                let Some(i) = self.frames.len().checked_sub(1) else {
                    return self.err(n, "return outside of a subprogram");
                };
                if let Some(value) = parts(n).next().filter(|_| self.frames[i].text) {
                    self.msg(&value)?;
                } else if let Some(value) = parts(n).next() {
                    let want = self.frames[i]
                        .result
                        .as_ref()
                        .map(|r| r.1.clone())
                        .or(self.frames[i].ret.clone());
                    let (t, v) = self.expr(&value, want.as_ref())?;
                    let dynamic = |t: &Ty| t.arr().filter(|a| a.dynamic != 0).is_some();
                    let (addr, ty) = match self.frames[i].result.clone() {
                        Some(result) => result,
                        None => {
                            // The result of this call lives in memory of its own: calls do not nest in themselves.
                            let ty = want.filter(|w| w.constrained()).unwrap_or(t.clone());
                            let result = match ty.arr().filter(|a| a.dynamic != 0) {
                                // A length that the code computes: the result is reached by a
                                // pointer, and has bounds of its own.
                                Some(a) => {
                                    let ty = Ty::Arr(Rc::new(Arr {
                                        base: a.base,
                                        elem: a.elem.clone(),
                                        dynamic: self.cx.k.alloc(16) as usize,
                                        ..*a
                                    }));
                                    (self.cx.k.alloc(8) as usize, ty)
                                }
                                None => (self.cx.k.alloc(ty.size() as usize) as usize, ty),
                            };
                            self.frames[i].result = Some(result.clone());
                            result
                        }
                    };
                    if let Some(a) = ty.arr().filter(|a| a.dynamic != 0) {
                        let (size, slot) = (self.size_v(&t), V::K(a.dynamic as i64));
                        let kept = match self.apart && i == 0 {
                            true => self.call(rt::rt_tmp as *const () as usize, &[size]),
                            false => self.temp_v(size),
                        };
                        self.copy(kept, v, size);
                        self.store(V::K(addr as i64), 0, &WORD, kept);
                        let (left, _, len) = self.bounds(t.arr().ok_or("internal: not an array")?);
                        self.store(slot, 0, &WORD, left);
                        self.store(slot, 8, &WORD, len);
                    } else {
                        if ty.arr().is_some() && (dynamic(&t) || t.size() != ty.size()) {
                            // Not the length of the first `return`: this result is kept apart,
                            // and the call picks it when it is the one that ran.
                            let (pointer, slot) = match self.frames[i].varying {
                                Some(slots) => slots,
                                None => (self.cx.k.alloc(8) as usize, self.cx.k.alloc(16) as usize),
                            };
                            self.frames[i].varying = Some((pointer, slot));
                            let size = self.size_v(&t);
                            let kept = self.temp_v(size);
                            self.copy(kept, v, size);
                            self.store(V::K(pointer as i64), 0, &WORD, kept);
                            let (left, _, len) =
                                self.bounds(t.arr().ok_or("internal: not an array")?);
                            self.store(V::K(slot as i64), 0, &WORD, left);
                            self.store(V::K(slot as i64), 8, &WORD, len);
                        } else {
                            self.same_size(n, &t, &ty)?;
                            self.store(V::K(addr as i64), 0, &ty, v);
                        }
                    }
                }
                self.b.ins().jump(self.frames[i].exit, &[]);
                let dead = self.b.create_block();
                self.b.switch_to_block(dead);
                self.dead = true;
                Ok(())
            }
            _ => self.unsupported(n, "this statement"),
        }
    }

    /// The alternative of a `case` that a selector of this value takes, when all the choices
    /// up to it are known now.
    fn chosen(&mut self, sty: &Ty, k: i64, n: &SyntaxNode) -> R<Option<SyntaxNode>> {
        for alt in n.children().filter(|c| c.kind() == K::CASE_ALTERNATIVE) {
            let Some(choices) = child(&alt, K::CHOICES) else {
                continue;
            };
            if has(&choices, K::OTHERS_KW) {
                return Ok(Some(alt));
            }
            for choice in choices.children() {
                let hit = if choice.kind() == K::RANGE_EXPR {
                    let (V::K(l), down, V::K(r)) = self.range(&choice)? else {
                        return Ok(None);
                    };
                    if down {
                        r <= k && k <= l
                    } else {
                        l <= k && k <= r
                    }
                } else {
                    let (_, V::K(c)) = self.expr(&choice, Some(sty))? else {
                        return Ok(None);
                    };
                    c == k
                };
                if hit {
                    return Ok(Some(alt));
                }
            }
        }
        Ok(None)
    }

    /// Jumps to `body` when the selector equals one of the choices, else to `next`.
    fn choices(
        &mut self,
        sty: &Ty,
        sv: V,
        choices: &SyntaxNode,
        body: Block,
        next: Block,
    ) -> R<()> {
        if has(choices, K::OTHERS_KW) {
            self.b.ins().jump(body, &[]);
            return Ok(());
        }
        // shortcut: a chain of compares; use a jump table when large case statements show up in profiles.
        for choice in choices.children() {
            let hit = if choice.kind() == K::RANGE_EXPR {
                let (l, down, r) = self.range(&choice)?;
                let (lo, hi) = if down { (r, l) } else { (l, r) };
                let (a, b) = (self.ibin(Op::Ge, sv, lo), self.ibin(Op::Le, sv, hi));
                self.ibin(Op::And, a, b)
            } else {
                let (cty, cv) = self.expr(&choice, Some(sty))?;
                if cty.size() != sty.size() {
                    return self.err(&choice, "choice of the wrong length");
                }
                match sty.arr() {
                    Some(_) => self.call(
                        rt::rt_mem_eq as *const () as usize,
                        &[sv, cv, V::K(sty.size() as i64)],
                    ),
                    None => self.ibin(Op::Eq, sv, cv),
                }
            };
            let miss = self.b.create_block();
            self.branch(hit, body, miss);
            self.b.switch_to_block(miss);
        }
        self.b.ins().jump(next, &[]);
        Ok(())
    }

    fn waveform(&mut self, p: &Place, w: &SyntaxNode, transport: i64) -> R<()> {
        let mut last = None;
        for (i, el) in w
            .children()
            .filter(|c| c.kind() == K::WAVEFORM_ELEMENT)
            .enumerate()
        {
            let delay = match after(&el, K::AFTER_KW) {
                Some(d) => match self.expr(&d, None)? {
                    (Ty::Time(..), v) => v,
                    _ => return self.err(&d, "expected a time"),
                },
                None => V::K(0),
            };
            let flags = transport | ((i > 0) as i64) << 1;
            // The times of a waveform go up; checked here when they are known.
            if let (V::K(now), Some(before)) = (delay, last.replace(delay))
                && matches!(before, V::K(b) if b >= now)
            {
                return self.err(&el, "the times of a waveform must go up");
            }
            // `s <= null after t;` disconnects the driver of a guarded signal.
            if el.descendants_with_tokens().next().map(|t| t.kind()) == Some(K::NULL_KW)
                || (el.first_token()).is_some_and(|t| t.kind() == K::NULL_KW)
            {
                self.disconnect(&el, p, delay, flags)?;
                continue;
            }
            let Some(value) = el.children().next() else {
                continue;
            };
            let (ty, v) = self.expr(&value, Some(&p.ty))?;
            self.in_range(&p.ty, Some(&value), &ty, v);
            self.assign(&el, p, (ty, v), delay, flags)?;
        }
        Ok(())
    }

    /// A `null` transaction on the driver of a guarded signal, `delay` from now.
    fn disconnect(&mut self, n: &SyntaxNode, p: &Place, delay: V, flags: i64) -> R<()> {
        let Some(net) = p.sig.filter(|s| self.cx.k.nets[*s as usize].kind != 0) else {
            return self.err(n, "`null` is for a signal declared `bus` or `register`");
        };
        let k = &mut self.cx.k;
        let drv = *self.drv.entry(net).or_insert_with(|| k.add_driver(net));
        let (_, off, len) = self.span(p, net);
        self.cx.k.drive(drv, off as usize, (off + len) as usize);
        let args = [V::K(drv as i64), delay, V::K(flags)];
        self.call(rt::rt_disconnect as *const () as usize, &args);
        Ok(())
    }

    /// The signal named `guard` that is visible at `n`, when no guarded block is around:
    /// its net and where it lies in it.
    fn named_guard(&mut self, n: &SyntaxNode) -> R<(u32, u32)> {
        match self.signal_named(n, "guard")? {
            Some(found) => Ok(found),
            None => self.err(
                n,
                "a guarded assignment without a guard: no guarded block around it and no signal named `guard`",
            ),
        }
    }

    /// The signal called `name` declared around `n`, innermost first: its net and where
    /// it lies in it. For names that the syntax implies, which have no reference.
    fn signal_named(&mut self, n: &SyntaxNode, name: &str) -> R<Option<(u32, u32)>> {
        let inner = [K::BLOCK_STMT, K::FOR_GENERATE_STMT, K::IF_GENERATE_STMT];
        for region in n.ancestors() {
            let own = |d: &SyntaxNode| {
                (d.ancestors().skip(1))
                    .take_while(|a| *a != region)
                    .all(|a| !inner.contains(&a.kind()))
            };
            let signals = region
                .descendants()
                .filter(|d| d.kind() == K::SIGNAL_DECL && own(d));
            for id in signals.flat_map(|d| {
                child(&d, K::IDENT_LIST)
                    .iter()
                    .flat_map(idents)
                    .collect::<Vec<_>>()
            }) {
                if &*identifier_key(id.text()) != name {
                    continue;
                }
                let d = self.decl_at(&id)?;
                if let Some(Obj::Sig { net, off, .. }) = self.cx.scope.get(&d).or(self.cx.global(d))
                {
                    return Ok(Some((*net, *off)));
                }
            }
        }
        Ok(None)
    }

    fn assign(
        &mut self,
        n: &SyntaxNode,
        p: &Place,
        (ty, v): (Ty, V),
        delay: V,
        flags: i64,
    ) -> R<()> {
        let Some(net) = p.sig else {
            return self.err(n, "the target is not a signal");
        };
        if ty.dynamic() && !p.ty.dynamic() && p.ty.composite() {
            // A value whose length the code computes: checked when the simulation runs.
            self.same_size(n, &ty, &p.ty)?;
        } else if ty.size() != p.ty.size() || ty.composite() != p.ty.composite() {
            return self.err(n, "the value does not fit the target");
        }
        // An `inout` port with conversions: its drivers are on a signal of their own.
        let net = self.cx.split.get(&net).copied().unwrap_or(net);
        let k = &mut self.cx.k;
        let drv = *self.drv.entry(net).or_insert_with(|| k.add_driver(net));
        let (_, off, len) = self.span(p, net);
        self.cx.k.drive(drv, off as usize, (off + len) as usize);
        let src = self.addr_of(&ty, v);
        self.call(
            rt::rt_assign as *const () as usize,
            &[
                V::K(drv as i64),
                p.noff,
                src,
                V::K(p.ty.size() as i64),
                delay,
                V::K(flags),
            ],
        );
        Ok(())
    }

    /// Suspends the process: on `sens` (default: what the condition reads),
    /// until `cond` holds, for at most `timeout` (-1: no limit).
    fn wait(
        &mut self,
        sens: Option<Vec<(u32, u32, u32)>>,
        cond: Option<SyntaxNode>,
        timeout: V,
    ) -> R<()> {
        if self.proc == NONE {
            return Err("a wait statement in a subprogram called outside of a process".into());
        }
        let wait = self.cx.k.add_wait(self.proc);
        let resume = self.b.create_block();
        self.resumes.push(resume);
        let state = self.resumes.len() as i64;
        let suspend = |fx: &mut Self, timeout: V| {
            fx.call(
                rt::rt_wait as *const () as usize,
                &[V::K(wait as i64), timeout],
            );
            let state = fx.b.ins().iconst(I64, state);
            fx.b.ins().return_(&[state]);
        };
        suspend(self, timeout);
        self.b.switch_to_block(resume);
        let mut list = sens.clone().unwrap_or_default();
        if let Some(c) = cond {
            let (check, again, cont) = (
                self.b.create_block(),
                self.b.create_block(),
                self.b.create_block(),
            );
            let timed_out = self.call(rt::rt_timed_out as *const () as usize, &[]);
            self.branch(timed_out, cont, check);
            self.b.switch_to_block(check);
            let mark = self.reads.len();
            let holds = self.cond(&c)?;
            let reads = self.reads.split_off(mark);
            if sens.is_none() {
                list = reads;
            }
            self.branch(holds, cont, again);
            self.b.switch_to_block(again);
            suspend(self, V::K(-2));
            self.b.switch_to_block(cont);
        }
        list.sort_unstable();
        list.dedup();
        self.cx.k.set_sens(wait, list);
        Ok(())
    }
}

fn prev_token_kind(mut el: vfl_syntax::SyntaxElement) -> Option<K> {
    loop {
        if !el.kind().is_trivia() {
            return Some(el.kind());
        }
        el = el.prev_sibling_or_token()?;
    }
}

/// The designator of an attribute name; `range` is a keyword, not an identifier.
/// `left - right` for a range whose bounds are the same expression plus or
/// minus a literal, as in `i*8+7 downto i*8`; `None` for any other range.
fn sliding(range: &SyntaxNode) -> Option<i64> {
    fn strip(mut n: SyntaxNode) -> SyntaxNode {
        while n.kind() == K::PAREN_EXPR && n.children().count() == 1 {
            n = n.children().next().unwrap();
        }
        n
    }
    let norm = |n: &SyntaxNode| {
        n.text()
            .to_string()
            .split_whitespace()
            .collect::<String>()
            .to_ascii_lowercase()
    };
    let split = |n: &SyntaxNode| -> Option<(String, i64)> {
        let sign = if has(n, K::PLUS) {
            1
        } else if has(n, K::MINUS) {
            -1
        } else {
            return None;
        };
        let (mut kids, _) = (n.children(), (n.kind() == K::BINARY_EXPR).then_some(())?);
        let (base, k) = (kids.next()?, kids.next()?);
        Some((
            norm(&strip(base)),
            sign * k.text().to_string().trim().parse::<i64>().ok()?,
        ))
    };
    if range.kind() != K::RANGE_EXPR {
        return None;
    }
    let mut bounds = range.children().map(strip);
    let (l, r) = (bounds.next()?, bounds.next()?);
    match (split(&l), split(&r)) {
        (Some((b, k)), _) if b == norm(&r) => Some(k),
        (_, Some((b, k))) if b == norm(&l) => Some(-k),
        (Some((bl, kl)), Some((br, kr))) if bl == br => Some(kl - kr),
        _ => None,
    }
}

fn attr_name(n: &SyntaxNode) -> String {
    tokens(n)
        .last()
        .map(|t| t.text().to_ascii_lowercase())
        .unwrap_or_default()
}

/// The name at the root of an indexed or sliced name.
fn first_name(n: &SyntaxNode) -> SyntaxNode {
    match n.kind() {
        K::CALL_EXPR | K::PAREN_EXPR => n.children().next().map_or(n.clone(), |c| first_name(&c)),
        _ => n.clone(),
    }
}

/// The elements of a bit string literal such as `x"a5"` or `8sx"f"`, in lower case.
fn bit_string(text: &str) -> Option<Vec<char>> {
    let (prefix, digits) = text.split_once('"')?;
    let digits = digits.strip_suffix('"')?;
    let width: String = prefix.chars().take_while(|c| c.is_ascii_digit()).collect();
    let per = match prefix.chars().last()? {
        'b' => 1,
        'o' => 3,
        'x' => 4,
        // `12d"13"`: the number in binary, with as many bits as it needs.
        'd' => 0,
        _ => return None,
    };
    let mut bits = vec![];
    if per == 0 {
        let number: u128 = digits.replace('_', "").parse().ok()?;
        bits = format!("{number:b}").chars().collect();
    }
    for c in digits.chars().filter(|_| per != 0) {
        match c.to_digit(1 << per) {
            Some(d) => bits.extend(
                (0..per)
                    .rev()
                    .map(|i| if d >> i & 1 == 1 { '1' } else { '0' }),
            ),
            None => bits.extend(std::iter::repeat_n(c.to_ascii_uppercase(), per)),
        }
    }
    if let Ok(width) = width.parse::<usize>() {
        let signed = prefix.contains('s');
        let pad = if signed { *bits.first()? } else { '0' };
        while bits.len() < width {
            bits.insert(0, pad);
        }
        bits.drain(..bits.len() - width);
    }
    Some(bits)
}

/// Checks a Verilog file as `vlog` does, with its `+incdir+` and `+define+` options: the names
/// of its modules, or the errors.
pub fn verilog_check(
    path: &std::path::Path,
    options: &[String],
) -> Result<Vec<String>, Vec<String>> {
    vl::read(path, options).map(|(root, _)| vl::modules_of(&root))
}

/// Elaborates and compiles `top` (`[lib.]entity[(arch)]`).
pub fn build(
    an: &Analysis,
    verilog: &[(std::path::PathBuf, Vec<String>)],
    top: &str,
    generics: &[(String, String)],
    plusargs: &[String],
    debug: bool,
) -> R<Design> {
    // `lib.top`: the unit of that library, when others have one of the name.
    let library = top.split('(').next().and_then(|n| n.rsplit_once('.'));
    let library = library.map(|(l, _)| l.to_string());
    let top = &top[library.as_ref().map_or(0, |l| l.len() + 1)..];
    let mut flags = settings::builder();
    flags.set("opt_level", "speed").map_err(|e| e.to_string())?;
    // The verifier checks the code this file builds: worth its time in debug builds only.
    flags
        .set(
            "enable_verifier",
            if cfg!(debug_assertions) {
                "true"
            } else {
                "false"
            },
        )
        .map_err(|e| e.to_string())?;
    let isa = cranelift_native::builder().map_err(|e| e.to_string())?;
    let isa = isa
        .finish(settings::Flags::new(flags))
        .map_err(|e| e.to_string())?;
    let call_conv = isa.default_call_conv();
    let module = JITModule::new(JITBuilder::with_isa(isa, default_libcall_names()));

    let mut decl_at = HashMap::new();
    for (id, decl) in an.decls() {
        decl_at
            .entry((decl.file, u32::from(decl.range.start())))
            .or_insert(id);
    }
    let mut ref_at = HashMap::new();
    for (unit, info) in an.units().iter().enumerate() {
        for r in an.unit_references(unit as UnitId) {
            ref_at.insert((info.file, u32::from(r.range.start())), r);
        }
    }
    let standard = |name: &str| {
        let found = an.decls().find(|(id, d)| {
            d.name == name
                && d.kind == DeclKind::Type
                && an.units()[id.unit as usize].library == "std"
        });
        found
            .map(|(id, _)| id)
            .ok_or_else(|| format!("internal: std.standard.{name} not found"))
    };
    let mut cx = Cx {
        an,
        roots: an.files().iter().map(|f| f.syntax()).collect(),
        decl_at,
        ref_at,
        k: Box::default(),
        module,
        call_conv,
        scope: HashMap::new(),
        file: 0,
        path: String::new(),
        insts: HashMap::new(),
        tracks: HashMap::new(),
        funcs: vec![],
        resolver_fns: HashMap::new(),
        resolvers: vec![],
        enum_tables: HashMap::new(),
        globals: HashMap::new(),
        generic_pkgs: HashMap::new(),
        bodies: Default::default(),
        cur_inst: HashMap::new(),
        inst_maps: HashMap::new(),
        instances: None,
        inst_subs: Default::default(),
        last_inst: None,
        prot_inst: HashMap::new(),
        scratches: 0,
        objects: vec![],
        inline: HashSet::new(),
        compiling: vec![],
        deferred: vec![],
        queue: false,
        queued: vec![],
        wanted: None,
        wanted_elem: None,
        texts_only: false,
        derefs: HashMap::new(),
        making: vec![],
        partial: vec![],
        texts: HashMap::new(),
        apart: vec![],
        given: HashMap::new(),
        given_used: HashSet::new(),
        vec_as: None,
        config: None,
        next_config: None,
        implied: vec![],
        guard: None,
        split: HashMap::new(),
        forced: HashSet::new(),
        depths: HashMap::new(),
        vl: vl::State::default(),
        vars: HashSet::new(),
        probe: None,
        parts: HashMap::new(),
        disconnects: HashMap::new(),
        boolean: standard("boolean")?,
        bit: standard("bit")?,
        string: standard("string")?,
        bit_vector: standard("bit_vector")?,
        character: standard("character")?,
    };
    // The generic packages: `package p is generic (...)`, and the body of each.
    let units = cx.an.units();
    for (u, info) in units.iter().enumerate() {
        let generic = info.kind == DeclKind::Package
            && (cx.unit_node(u as UnitId)).is_ok_and(|n| child(&n, K::GENERIC_CLAUSE).is_some());
        if generic {
            cx.generic_pkgs.insert((info.file, info.index), u as UnitId);
            let body = units.iter().find(|b| {
                b.kind == DeclKind::PackageBody
                    && b.primary.as_deref() == Some(info.name.as_str())
                    && b.library == info.library
            });
            cx.generic_pkgs
                .extend(body.map(|b| ((b.file, b.index), u as UnitId)));
        }
    }
    cx.k.debug = debug;

    cx.vl.plusargs = plusargs.to_vec();
    for (path, options) in verilog {
        vl::load(&mut cx, path, options)?;
    }
    if cx.vl.modules.contains_key(top) {
        let mut params = HashMap::new();
        for (key, value) in generics {
            params.insert(
                key.trim_start_matches('!').to_string(),
                value.parse().map_err(|_| {
                    format!("parameter {key}={value}: only integer values are supported yet")
                })?,
            );
        }
        vl::instance(&mut cx, top, format!("/{top}"), &params, &HashMap::new())?;
        return finish(cx);
    }
    let (name, arch) = match top.split_once('(') {
        Some((n, a)) => (n, Some(identifier_key(a.trim_end_matches(')')))),
        None => (top, None),
    };
    let (name, library) = (identifier_key(name), library.as_deref());
    // The top is an entity, or a configuration of one.
    let (ent, arch) = match cx.unit_in(DeclKind::Entity, &name, library) {
        Some(ent) => (ent, arch.map(|a| a.to_string())),
        None => {
            let b = (cx.configuration_in(&name, library))
                .map_err(|_| format!("no entity `{name}` in the compiled libraries"))?;
            cx.next_config = b.config;
            (b.ent, b.arch)
        }
    };
    let arch = cx.find_arch(ent, arch.as_deref())?;
    // `-G` comes with a `!` before the name.
    cx.given = (generics.iter())
        .map(|(key, value)| (identifier_key(key.trim_start_matches('!')), value.clone()))
        .collect();
    cx.forced = (generics.iter())
        .filter_map(|(key, _)| Some(identifier_key(key.strip_prefix('!')?)))
        .collect();
    let name = cx.an.units()[ent as usize].name.to_lowercase();
    instance(
        &mut cx,
        ent,
        arch,
        format!("/{name}"),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
    )?;
    if let Some(name) = cx.given.keys().find(|k| !cx.given_used.contains(*k)) {
        return Err(format!(
            "no generic `{name}` in the design takes the value given with -g"
        ));
    }
    finish(cx)
}

/// Compiles the queued processes on as many threads as there are cores, then gives them to
/// the module in the order they were queued.
fn compile_queued(cx: &mut Cx) -> R<()> {
    use cranelift_module::ModuleReloc;
    let mut queued = std::mem::take(&mut cx.queued);
    let isa = cx.module.isa();
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(queued.len().max(1));
    let next = std::sync::atomic::AtomicUsize::new(0);
    let slots: Vec<std::sync::Mutex<&mut (FuncId, cranelift_codegen::Context)>> =
        queued.iter_mut().map(std::sync::Mutex::new).collect();
    type Made = R<(u64, Vec<u8>, Vec<ModuleReloc>)>;
    let made: Vec<std::sync::Mutex<Option<Made>>> =
        slots.iter().map(|_| Default::default()).collect();
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(slot) = slots.get(i) else { break };
                    let mut slot = slot.lock().unwrap();
                    let (id, ctx) = &mut **slot;
                    let out = match ctx.compile(isa, &mut Default::default()) {
                        Ok(code) => Ok(code.buffer.alignment as u64),
                        Err(e) => Err(format!("internal: code generation failed: {:?}", e.inner)),
                    };
                    let out = out.map(|align| {
                        let code = ctx.compiled_code().unwrap();
                        let relocs = code.buffer.relocs().iter();
                        let relocs =
                            relocs.map(|r| ModuleReloc::from_mach_reloc(r, &ctx.func, *id));
                        (align, code.code_buffer().to_vec(), relocs.collect())
                    });
                    *made[i].lock().unwrap() = Some(out);
                }
            });
        }
    });
    drop(slots);
    for ((id, _), out) in queued.iter().zip(made) {
        let (align, bytes, relocs) = out.into_inner().unwrap().unwrap()?;
        cx.module
            .define_function_bytes(*id, align, &bytes, &relocs)
            .map_err(|e| format!("internal: code generation failed: {e:?}"))?;
    }
    Ok(())
}

/// Links the compiled code to the processes it belongs to.
fn finish(mut cx: Cx) -> R<Design> {
    // An assertion of severity failure in what elaboration computes: nothing is loaded.
    if cx.k.finished {
        return Err("Error loading design".into());
    }
    compile_queued(&mut cx)?;
    cx.module
        .finalize_definitions()
        .map_err(|e| e.to_string())?;
    for (id, proc) in &cx.funcs {
        let f = cx.module.get_finalized_function(*id) as usize;
        match *proc {
            NONE => cx.k.inits.push(f),
            p => cx.k.procs[p as usize].func = f,
        }
    }
    for (id, net, off, size, buf) in std::mem::take(&mut cx.resolvers) {
        let f = cx.module.get_finalized_function(id) as usize;
        let part = rt::Resolve { off, size, buf, f };
        cx.k.nets[net as usize].user.push(part);
    }
    for (id, reads) in std::mem::take(&mut cx.implied) {
        let f = cx.module.get_finalized_function(id) as usize;
        cx.k.implied.push((f, reads));
    }
    Ok(Design {
        k: cx.k,
        module: Some(cx.module),
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn bit_strings() {
        let s = |t| super::bit_string(t).map(|b| b.into_iter().collect::<String>());
        assert_eq!(s("x\"a5\"").as_deref(), Some("10100101"));
        assert_eq!(s("b\"1z\"").as_deref(), Some("1Z"));
        assert_eq!(s("6x\"f\"").as_deref(), Some("001111"));
        assert_eq!(s("6sx\"f\"").as_deref(), Some("111111"));
        assert_eq!(s("o\"7\"").as_deref(), Some("111"));
        assert_eq!(s("d\"1_0\"").as_deref(), Some("1010"));
        assert_eq!(s("8d\"11\"").as_deref(), Some("00001011"));
    }
}
