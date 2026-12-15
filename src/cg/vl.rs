//! Verilog: elaboration of modules, and code for their processes.
//!
//! shortcut: a first slice. Values are vectors of std_ulogic bytes (as VHDL's
//! std_logic_vector, so that nets can be shared with VHDL) and each operator is one call
//! to a kernel helper; compile expressions to machine words when Verilog speed matters.

use vfl_verilog_syntax::{SyntaxKind as VK, SyntaxNode as VNode};

use std::rc::Rc;

use super::*;

/// Where each line of a text with its included files in place comes from: file and line.
type Lines = Vec<(Rc<str>, u32)>;

type Tree = Rc<std::cell::RefCell<HashMap<String, HashMap<String, Sym>>>>;

#[derive(Default)]
pub(super) struct State {
    /// Every module, by name, with the path of its file.
    pub modules: HashMap<String, (VNode, String, Rc<Lines>)>,
    /// What each instance declares, by its path, for names like `tb.dut.ready`.
    tree: Tree,
    /// What `vsim +name[=value]` gave, without the `+`.
    pub plusargs: Vec<String>,
    /// The driver that all procedural assignments to a net share: the last write wins.
    drv: HashMap<u32, u32>,
    /// Where `continue` and `break` go, for each loop around the statement being compiled.
    loops: Vec<(Block, Block)>,
    /// The result and the end of each task or function being expanded, for `return`.
    returns: Vec<(Option<Sig>, Block)>,
    /// The delay of the assignment being compiled: `a <= #2 b;`, `assign #2 a = b;`.
    after: Option<V>,
    /// The named blocks around the statement being compiled and where each ends, for `disable`.
    blocks: Vec<(String, Block)>,
    /// The calls of `$monitor` met in the module being elaborated: where, what they print,
    /// and the variable that starts them.
    monitors: Vec<(Scope, VNode, Vec<VNode>, Sig)>,
    /// The branches of the `fork`s met: a statement, the variable that starts it and the one
    /// that says it is done.
    forks: Vec<(Scope, VNode, Sig, Sig)>,
}

/// A type: `[left:right]`, and the members of a packed struct.
#[derive(Clone, Copy)]
struct Type {
    range: (i64, i64),
    signed: bool,
    /// A variable, which starts as X, and not a net, which starts as Z.
    var: bool,
    /// A type of two states, which starts as 0.
    zero: bool,
    // shortcut: leaked, to keep signals `Copy`; a few bytes for each struct type of each instance.
    fields: &'static [Field],
    /// The dimensions after the first, `[7:0]` of `logic [3:0][7:0]`: `range` counts
    /// elements of these.
    inner: &'static [(i64, i64)],
    /// A real number: its 64 bits.
    real: bool,
    /// A `string`.
    text: bool,
}

/// How many elements the dimensions hold together.
fn volume(dims: &[(i64, i64)]) -> u32 {
    dims.iter().map(|d| span(d.0, d.1)).product()
}

/// A member of a packed struct: `off` bits from the left of the struct.
#[derive(Clone, Copy)]
struct Field {
    name: &'static str,
    off: u32,
    ty: Type,
}

impl Type {
    fn bits(w: u32, signed: bool) -> Type {
        Type {
            range: (w as i64 - 1, 0),
            signed,
            var: false,
            zero: false,
            fields: &[],
            inner: &[],
            real: false,
            text: false,
        }
    }

    /// How many bits.
    fn width(&self) -> u32 {
        span(self.range.0, self.range.1) * volume(self.inner)
    }
}

/// A net or a variable: `w` bytes per element at `off` of `net`, declared `[left:right]`.
#[derive(Clone, Copy)]
pub(super) struct Sig {
    pub net: u32,
    pub off: u32,
    pub w: u32,
    left: i64,
    right: i64,
    signed: bool,
    /// The elements of a memory `[aleft:aright]`, or 0.
    elems: u32,
    aleft: i64,
    aright: i64,
    fields: &'static [Field],
    /// The packed dimensions after `[left:right]`, which then counts elements of these.
    inner: &'static [(i64, i64)],
    /// The dimensions of a memory after `[aleft:aright]`.
    outer: &'static [(i64, i64)],
    /// A real number: its 64 bits.
    real: bool,
    /// A `string`.
    text: bool,
}

impl Sig {
    /// A signal of VHDL as a port of a module: a vector `[w-1:0]`.
    pub fn port(net: u32, off: u32, w: u32) -> Sig {
        Sig {
            net,
            off,
            w,
            left: w as i64 - 1,
            right: 0,
            signed: false,
            elems: 0,
            aleft: 0,
            aright: 0,
            fields: &[],
            inner: &[],
            outer: &[],
            real: false,
            text: false,
        }
    }

    /// How many bytes of the net, with every element of a memory.
    fn total(&self) -> u32 {
        self.w * self.elems.max(1) * volume(self.outer)
    }

    /// An element of this memory: a memory itself when it has more dimensions.
    fn element(self) -> Sig {
        match self.outer.split_first() {
            Some((d, rest)) => Sig {
                aleft: d.0,
                aright: d.1,
                elems: span(d.0, d.1),
                outer: rest,
                ..self
            },
            None => Sig { elems: 0, ..self },
        }
    }

    /// What `[i]` selects of this vector: a bit, or an element when it has more dimensions.
    fn bit(self) -> Sig {
        let (left, right, inner) = match self.inner.split_first() {
            Some((d, rest)) => (d.0, d.1, rest),
            None => (0, 0, self.inner),
        };
        Sig {
            w: volume(self.inner),
            left,
            right,
            inner,
            fields: &[],
            ..self
        }
    }
}

#[derive(Clone)]
enum Sym {
    Param(i64),
    Sig(Sig),
    /// A task or a function: its declaration.
    Sub(VNode),
    Type(Type),
}

/// What a name is: declared or imported here, or `package::name`.
fn find(sc: &Scope, name: &str) -> Option<Sym> {
    if let Some((package, name)) = name.split_once("::") {
        let tree = sc.tree.borrow();
        return tree
            .get(&format!("::{}", package.trim()))?
            .get(name.trim())
            .cloned();
    }
    sc.syms.get(name).cloned()
}

/// A scope for the body of a block or of a subprogram `decl`, which sees the names of its
/// package when it has one.
fn inner(sc: &Scope, decl: Option<&VNode>) -> Scope {
    let mut syms = sc.syms.clone();
    let package = decl
        .and_then(|d| d.parent())
        .filter(|p| p.kind() == VK::PACKAGE_DECL)
        .and_then(|p| ident(&p));
    if let Some(package) = package.and_then(|p| sc.tree.borrow().get(&format!("::{p}")).cloned()) {
        syms.extend(package);
    }
    Scope {
        syms,
        ports: vec![],
        file: sc.file.clone(),
        lines: sc.lines.clone(),
        tree: sc.tree.clone(),
        path: sc.path.clone(),
    }
}

struct Scope {
    syms: HashMap<String, Sym>,
    /// The ports of the module, in order.
    ports: Vec<String>,
    file: String,
    lines: Rc<Lines>,
    tree: Tree,
    path: String,
}

/// Part of a signal: `w` bytes at `pos` of its net, which must lie within `lo..hi`.
struct Sel {
    sig: Sig,
    pos: V,
    w: u32,
    lo: u32,
    hi: u32,
}

const X: u8 = 1;
const Z: u8 = 4;

fn kids(n: &VNode) -> Vec<VNode> {
    n.children().collect()
}

/// The texts of the tokens directly in `n`: keywords and operators.
fn toks(n: &VNode) -> Vec<String> {
    n.children_with_tokens()
        .filter_map(|e| e.into_token())
        .filter(|t| !t.kind().is_trivia())
        .map(|t| t.text().to_string())
        .collect()
}

fn has_tok(n: &VNode, text: &str) -> bool {
    toks(n).iter().any(|t| t == text)
}

fn kid(n: &VNode, kind: VK) -> Option<VNode> {
    n.children().find(|c| c.kind() == kind)
}

/// The identifier of a `NAME` or `NAME_REF` in or at `n`.
fn ident(n: &VNode) -> Option<String> {
    let name = if matches!(n.kind(), VK::NAME | VK::NAME_REF) {
        Some(n.clone())
    } else {
        n.children()
            .find(|c| matches!(c.kind(), VK::NAME | VK::NAME_REF))
    };
    name.map(|n| n.text().to_string().trim().to_string())
}

/// The file and the line where `n` starts: an included file has lines of its own.
fn place<'s>(sc: &'s Scope, n: &VNode) -> (&'s str, u32) {
    let start = usize::from(n.text_range().start());
    let text = n.ancestors().last().map(|r| r.text().to_string());
    let line = text.map_or(0, |t| t.get(..start).map_or(0, |t| t.matches('\n').count()));
    match sc.lines.get(line) {
        Some((file, line)) => (file, *line),
        None => (&sc.file, line as u32 + 1),
    }
}

fn verr<T>(sc: &Scope, n: &VNode, msg: &str) -> R<T> {
    let (file, line) = place(sc, n);
    Err(format!("{file}({line}): {msg}"))
}

fn unsupported<T>(sc: &Scope, n: &VNode, what: &str) -> R<T> {
    verr(sc, n, &format!("{what} is not supported yet in Verilog"))
}

/// The bits of a number, most significant first, and whether it is signed.
fn number(text: &str) -> Option<(Vec<u8>, bool)> {
    let text: String = text
        .chars()
        .filter(|c| *c != '_' && !c.is_whitespace())
        .collect();
    let Some((size, rest)) = text.split_once('\'') else {
        let v: u64 = text.parse().ok()?;
        let width = if v >> 31 == 0 { 32 } else { 64 };
        return Some((
            (0..width).rev().map(|i| 2 + ((v >> i) & 1) as u8).collect(),
            true,
        ));
    };
    let rest = rest.to_ascii_lowercase();
    let (signed, rest) = match rest.strip_prefix('s') {
        Some(r) => (true, r),
        None => (false, rest.as_str()),
    };
    let (base, digits) = rest.split_at(1);
    let per = match base {
        "b" => 1,
        "o" => 3,
        "h" => 4,
        "d" => 0,
        _ => return None,
    };
    let mut bits = vec![];
    if per == 0 {
        match digits {
            "x" => bits.push(X),
            "z" | "?" => bits.push(Z),
            _ => {
                let v: u128 = digits.parse().ok()?;
                bits.extend(
                    (0..128)
                        .rev()
                        .map(|i| 2 + ((v >> i) & 1) as u8)
                        .skip_while(|b| *b == 2),
                );
                bits.insert(0, 2);
            }
        }
    }
    for c in digits.chars().filter(|_| per > 0) {
        match c {
            'x' => bits.extend(std::iter::repeat_n(X, per)),
            'z' | '?' => bits.extend(std::iter::repeat_n(Z, per)),
            _ => {
                let v = c.to_digit(1 << per)?;
                bits.extend((0..per).rev().map(|i| 2 + ((v >> i) & 1) as u8));
            }
        }
    }
    let width: usize = if size.is_empty() {
        bits.len().max(32)
    } else {
        size.parse().ok()?
    };
    // A number shorter than its size is extended with 0, or with its X or Z.
    let fill = match bits.first() {
        Some(&b) if b == X || b == Z => b,
        _ => 2,
    };
    while bits.len() < width {
        bits.insert(0, fill);
    }
    Some((bits[bits.len() - width..].to_vec(), signed))
}

fn bits_of(v: i128, w: u32) -> Vec<u8> {
    (0..w)
        .rev()
        .map(|i| {
            if i < 127 {
                2 + ((v >> i) & 1) as u8
            } else {
                2 + (v < 0) as u8
            }
        })
        .collect()
}

fn resize(bits: &[u8], w: u32, signed: bool) -> Vec<u8> {
    let fill = if signed {
        bits.first().copied().unwrap_or(2)
    } else {
        2
    };
    let mut out = vec![fill; (w as usize).saturating_sub(bits.len())];
    out.extend_from_slice(&bits[bits.len().saturating_sub(w as usize)..]);
    out
}

fn string_bits(text: &str) -> Vec<u8> {
    unescape(text)
        .bytes()
        .flat_map(|b| (0..8).rev().map(move |i| 2 + ((b >> i) & 1)))
        .collect()
}

thread_local! {
    /// The texts that parameters hold: a parameter is an integer, so a text is `TEXT` plus
    /// its place here. The same text has the same number, which is all `==` needs.
    static TEXTS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(vec![]) };
}

// shortcut: a text as a parameter compares equal or not, and is no number ("A" + 1 is
// wrong); give parameters real bit vectors when a design computes on its texts.
const TEXT: i64 = 0x5354_5200_0000_0000;

/// The constant that stands for a text.
fn text_id(text: &str) -> i64 {
    TEXTS.with_borrow_mut(|t| {
        let at = t.iter().position(|x| x == text).unwrap_or(t.len());
        if at == t.len() {
            t.push(text.to_string());
        }
        TEXT + at as i64
    })
}

/// The text that a constant stands for.
fn text_of(v: i64) -> Option<String> {
    TEXTS.with_borrow(|t| t.get(usize::try_from(v.checked_sub(TEXT)?).ok()?).cloned())
}

thread_local! {
    /// The real numbers that parameters hold, as their texts: `REAL` plus the place here.
    static REALS: std::cell::RefCell<Vec<f64>> = const { std::cell::RefCell::new(vec![]) };
}

thread_local! {
    /// Whether a source of the design may have a real number: when none does, no expression
    /// is looked at twice to see whether it is one.
    static ANY_REAL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

const REAL: i64 = 0x5245_4100_0000_0000;

/// The constant that stands for a real number.
fn real_id(x: f64) -> i64 {
    REALS.with_borrow_mut(|r| {
        let at = r
            .iter()
            .position(|y| y.to_bits() == x.to_bits())
            .unwrap_or(r.len());
        if at == r.len() {
            r.push(x);
        }
        REAL + at as i64
    })
}

/// The real number that a constant stands for.
fn real_of(v: i64) -> Option<f64> {
    REALS.with_borrow(|r| r.get(usize::try_from(v.checked_sub(REAL)?).ok()?).copied())
}

/// A literal that is a real number: `1.5`, `2e3`.
fn real_literal(text: &str) -> Option<f64> {
    let t = text.trim().replace('_', "");
    let real = t.contains('.') || t.contains(['e', 'E']);
    (real && !t.contains(['\'', '"']))
        .then(|| t.parse().ok())
        .flatten()
}

/// The bits of a real number, as a vector.
fn real_bits(x: f64) -> Vec<u8> {
    (0..64)
        .rev()
        .map(|i| 2 + ((x.to_bits() >> i) & 1) as u8)
        .collect()
}

/// Both sides as real numbers, when one of them is one and both are constants.
fn kreal2(sc: &Scope, a: &VNode, b: &VNode) -> Option<(f64, f64)> {
    let (x, y) = (kreal(sc, a), kreal(sc, b));
    let int = |n: &VNode| konst(sc, n).ok().map(|v| v as f64);
    (x.is_some() || y.is_some()).then_some(())?;
    Some((x.or_else(|| int(a))?, y.or_else(|| int(b))?))
}

/// A constant expression that is a real number.
fn kreal(sc: &Scope, n: &VNode) -> Option<f64> {
    if !ANY_REAL.get() {
        return None;
    }
    let k = kids(n);
    match n.kind() {
        VK::LITERAL => real_literal(&n.text().to_string()),
        VK::NAME_REF => match find(sc, n.text().to_string().trim()) {
            Some(Sym::Param(v)) => real_of(v),
            _ => None,
        },
        VK::PAREN_EXPR if k.len() == 1 => kreal(sc, &k[0]),
        VK::UNARY_EXPR if k.len() == 1 => match op_of(n).as_str() {
            "-" => kreal(sc, &k[0]).map(|x| -x),
            "+" => kreal(sc, &k[0]),
            _ => None,
        },
        VK::BINARY_EXPR if k.len() == 2 => {
            let code = REAL_OPS.iter().position(|o| *o == op_of(n))?;
            let (a, b) = kreal2(sc, &k[0], &k[1])?;
            Some(rt::real_op(code as i64, a, b))
        }
        VK::CALL_EXPR => {
            let name = k.first()?.text().to_string();
            let args = kid(n, VK::ARG_LIST).map(|a| kids(&a)).unwrap_or_default();
            let arg = |i: usize| -> Option<f64> {
                let a = args.get(i)?;
                kreal(sc, a).or_else(|| konst(sc, a).ok().map(|v| v as f64))
            };
            match name.trim() {
                "$itor" => arg(0),
                name => {
                    let code = rt::REAL_FNS.iter().position(|f| *f == name)?;
                    Some(rt::real_fn(code as i64, arg(0)?, arg(1).unwrap_or(0.0)))
                }
            }
        }
        _ => None,
    }
}

/// Whether an expression is a `string`.
fn is_text(sc: &Scope, n: &VNode) -> bool {
    let name = n
        .children()
        .next()
        .map(|h| h.text().to_string())
        .unwrap_or_default();
    let returns_text = |decl: &VNode| {
        data_type(&inner(sc, Some(decl)), kid(decl, VK::DATA_TYPE).as_ref()).is_ok_and(|t| t.text)
    };
    match n.kind() {
        VK::CALL_EXPR => {
            name.trim() == "$sformatf"
                || matches!(find(sc, name.trim()), Some(Sym::Sub(decl)) if returns_text(&decl))
        }
        _ => shape(sc, n).is_ok_and(|s| s.0.text),
    }
}

/// How many characters a `string` holds.
const STRING: i64 = 256;

/// The operators that give a real number when a side is one.
const REAL_OPS: [&str; 6] = ["+", "-", "*", "/", "**", "%"];
const COMPARE: [&str; 8] = ["==", "!=", "<", "<=", ">", ">=", "===", "!=="];

/// Whether an expression is a real number.
fn is_real(sc: &Scope, n: &VNode) -> bool {
    if !ANY_REAL.get() {
        return false;
    }
    let k = kids(n);
    match n.kind() {
        VK::LITERAL => real_literal(&n.text().to_string()).is_some(),
        VK::NAME_REF if is_system(n, "$realtime") => true,
        VK::NAME_REF | VK::FIELD_EXPR | VK::INDEX_EXPR => {
            match find(sc, n.text().to_string().trim()) {
                Some(Sym::Param(v)) => real_of(v).is_some(),
                _ => shape(sc, n).is_ok_and(|s| s.0.real && s.0.elems == 0),
            }
        }
        VK::PAREN_EXPR if k.len() == 1 => is_real(sc, &k[0]),
        VK::UNARY_EXPR if k.len() == 1 => {
            matches!(op_of(n).as_str(), "-" | "+") && is_real(sc, &k[0])
        }
        VK::BINARY_EXPR if k.len() == 2 => {
            REAL_OPS.contains(&op_of(n).as_str()) && (is_real(sc, &k[0]) || is_real(sc, &k[1]))
        }
        VK::CONDITIONAL_EXPR if k.len() == 3 => is_real(sc, &k[1]) || is_real(sc, &k[2]),
        VK::CALL_EXPR => {
            let name = k.first().map(|h| h.text().to_string()).unwrap_or_default();
            let name = name.trim();
            let returns_real = |decl: &VNode| {
                data_type(&inner(sc, Some(decl)), kid(decl, VK::DATA_TYPE).as_ref())
                    .is_ok_and(|t| t.real)
            };
            matches!(name, "$realtime" | "$itor" | "$bitstoreal")
                || rt::REAL_FNS.contains(&name)
                || matches!(find(sc, name), Some(Sym::Sub(decl)) if returns_real(&decl))
        }
        _ => false,
    }
}

/// The bits of a parameter, in `w` bits.
fn param_bits(v: i64, w: u32) -> Vec<u8> {
    if let Some(x) = real_of(v) {
        return bits_of(x.round() as i128, w);
    }
    match text_of(v) {
        Some(text) => resize(&string_bits(&text), w, false),
        None => bits_of(v as i128, w),
    }
}

/// The text of a string literal.
fn unescape(literal: &str) -> String {
    let inner = literal.trim().trim_start_matches('"').trim_end_matches('"');
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        match (c, c == '\\').1.then(|| chars.next()).flatten() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some(other) => out.push(other),
            None => out.push(c),
        }
    }
    out
}

/// The operator of a unary, binary or assignment expression.
fn op_of(n: &VNode) -> String {
    toks(n)
        .into_iter()
        .find(|t| !matches!(t.as_str(), "(" | ")" | ";"))
        .unwrap_or_default()
}

/// A constant expression: parameters, numbers and operators on them. A real number is
/// rounded: `kval` keeps it.
fn konst(sc: &Scope, n: &VNode) -> R<i64> {
    let v = kval(sc, n)?;
    Ok(real_of(v).map_or(v, |x| x.round() as i64))
}

/// A constant expression, which may be a text (`text_of`) or a real number (`real_of`).
fn kval(sc: &Scope, n: &VNode) -> R<i64> {
    let k = kids(n);
    if let Some(x) = kreal(sc, n) {
        return Ok(real_id(x));
    }
    if let (VK::BINARY_EXPR, [a, b]) = (n.kind(), k.as_slice())
        && let Some(code) = COMPARE.iter().position(|o| *o == op_of(n))
        && let Some((x, y)) = kreal2(sc, a, b)
    {
        return Ok(rt::real_compare(code as i64, x, y) as i64);
    }
    match n.kind() {
        VK::LITERAL if matches!(n.text().to_string().trim(), "'0" | "'1") => {
            // `'0` and `'1`: every bit.
            Ok(-((n.text().to_string().trim() == "'1") as i64))
        }
        VK::CAST_EXPR if !k.is_empty() => konst(sc, k.last().unwrap()),
        VK::LITERAL if n.text().to_string().trim_start().starts_with('"') => {
            Ok(text_id(&unescape(&n.text().to_string())))
        }
        VK::LITERAL => {
            let (bits, signed) = number(&n.text().to_string())
                .ok_or(())
                .or_else(|()| verr(sc, n, "malformed number"))?;
            if bits.iter().any(|b| *b == X || *b == Z) {
                return verr(sc, n, "a constant with unknown bits");
            }
            let v = bits
                .iter()
                .fold(0i128, |acc, b| (acc << 1) | (*b == 3) as i128);
            let sign = signed && bits[0] == 3 && bits.len() < 127;
            Ok((if sign { v - (1i128 << bits.len()) } else { v }) as i64)
        }
        VK::NAME_REF => match find(sc, n.text().to_string().trim()) {
            Some(Sym::Param(v)) => Ok(v),
            _ => verr(
                sc,
                n,
                &format!("`{}` is not a constant", n.text().to_string().trim()),
            ),
        },
        VK::PAREN_EXPR if k.len() == 1 => konst(sc, &k[0]),
        VK::UNARY_EXPR if k.len() == 1 => {
            let v = konst(sc, &k[0])?;
            match op_of(n).as_str() {
                "-" => Ok(v.wrapping_neg()),
                "+" => Ok(v),
                "!" => Ok((v == 0) as i64),
                "~" => Ok(!v),
                _ => verr(sc, n, "this operator in a constant"),
            }
        }
        VK::BINARY_EXPR if k.len() == 2 => {
            let (a, b) = (konst(sc, &k[0])?, konst(sc, &k[1])?);
            Ok(match op_of(n).as_str() {
                "+" => a.wrapping_add(b),
                "-" => a.wrapping_sub(b),
                "*" => a.wrapping_mul(b),
                "/" | "%" if b == 0 => return verr(sc, n, "division by zero in a constant"),
                "/" => a / b,
                "%" => a % b,
                "**" => a.wrapping_pow(b.clamp(0, 63) as u32),
                "<<" | "<<<" => a.wrapping_shl(b as u32),
                ">>" | ">>>" => a.wrapping_shr(b as u32),
                "==" => (a == b) as i64,
                "!=" => (a != b) as i64,
                "<" => (a < b) as i64,
                "<=" => (a <= b) as i64,
                ">" => (a > b) as i64,
                ">=" => (a >= b) as i64,
                "&&" => (a != 0 && b != 0) as i64,
                "||" => (a != 0 || b != 0) as i64,
                "&" => a & b,
                "|" => a | b,
                "^" => a ^ b,
                _ => return verr(sc, n, "this operator in a constant"),
            })
        }
        VK::CONDITIONAL_EXPR if k.len() == 3 => {
            konst(sc, &k[if konst(sc, &k[0])? != 0 { 1 } else { 2 }])
        }
        VK::CONCAT_EXPR => k.iter().try_fold(0i64, |acc, c| {
            let w = width(sc, c)?.0;
            Ok(acc.checked_shl(w).unwrap_or(0)
                | konst(sc, c)? & (1i64.checked_shl(w).unwrap_or(0).wrapping_sub(1)))
        }),
        VK::CALL_EXPR if n.text().to_string().trim_start().starts_with("$clog2") => {
            let arg = kid(n, VK::ARG_LIST)
                .and_then(|a| a.children().next())
                .ok_or(())
                .or_else(|()| verr(sc, n, "$clog2 needs an argument"))?;
            let v = konst(sc, &arg)?.max(1) as u64;
            Ok((64 - (v - 1).leading_zeros()) as i64)
        }
        VK::CALL_EXPR if n.text().to_string().trim_start().starts_with("$bits") => {
            let arg = kid(n, VK::ARG_LIST)
                .and_then(|a| a.children().next())
                .ok_or(())
                .or_else(|()| verr(sc, n, "$bits needs an argument"))?;
            match find(sc, arg.text().to_string().trim()) {
                Some(Sym::Type(t)) => Ok(t.width() as i64),
                _ => Ok(width(sc, &arg)?.0 as i64),
            }
        }
        VK::CALL_EXPR => {
            let name = k.first().map(|h| h.text().to_string().trim().to_string());
            let Some(Sym::Sub(decl)) = find(sc, &name.clone().unwrap_or_default()) else {
                return verr(sc, n, "this is not a constant expression");
            };
            let args = kid(n, VK::ARG_LIST).map(|a| kids(&a)).unwrap_or_default();
            let args = args.iter().map(|a| konst(sc, a)).collect::<R<Vec<_>>>()?;
            kcall(sc, n, &name.unwrap_or_default(), &decl, &args)
        }
        _ => verr(sc, n, "this is not a constant expression"),
    }
}

/// A function in a constant expression (`localparam W = log2(DEPTH);`), run on integers.
/// shortcut: every variable is a 64 bit integer whatever its declaration, and only whole
/// variables are assigned; compile the function when a design needs more.
fn kcall(sc: &Scope, at: &VNode, name: &str, decl: &VNode, args: &[i64]) -> R<i64> {
    if decl.kind() != VK::FUNCTION_DECL {
        return verr(sc, at, &format!("`{name}` is a task, it has no value"));
    }
    let name = name.rsplit("::").next().unwrap_or(name).trim();
    let mut inner = inner(sc, Some(decl));
    // Where `return` puts the value.
    inner.ports = vec![name.to_string()];
    inner.syms.insert(name.to_string(), Sym::Param(0));
    let names = |d: &VNode| -> Vec<String> {
        let declared = d.children().filter(|c| c.kind() == VK::DECLARATOR);
        declared.filter_map(|c| ident(&c)).collect()
    };
    let mut formals = vec![];
    let listed = kid(decl, VK::PORT_LIST)
        .map(|l| kids(&l))
        .unwrap_or_default();
    for d in listed.iter().chain(kids(decl).iter()) {
        match d.kind() {
            VK::PORT => formals.extend(ident(d)),
            VK::PORT_DECL => formals.extend(names(d)),
            VK::DATA_DECL | VK::LOCAL_DECL => {
                for v in d.children().filter(|c| c.kind() == VK::DECLARATOR) {
                    let init = v.children().filter(|c| c.kind() != VK::NAME).last();
                    let init = init.map_or(Ok(0), |i| konst(&inner, &i))?;
                    inner.syms.extend(ident(&v).map(|v| (v, Sym::Param(init))));
                }
            }
            _ => {}
        }
    }
    if formals.len() != args.len() {
        let (takes, given) = (formals.len(), args.len());
        return verr(
            sc,
            at,
            &format!("`{name}` takes {takes} arguments, {given} are given"),
        );
    }
    inner
        .syms
        .extend(formals.into_iter().zip(args.iter().map(|a| Sym::Param(*a))));
    let mut steps = 0;
    for stmt in decl.children().filter(|c| !is_declaration(c)) {
        if kstmt(&mut inner, &stmt, &mut steps)? != Flow::Next {
            break;
        }
    }
    match inner.syms.get(name) {
        Some(Sym::Param(v)) => Ok(*v),
        _ => verr(sc, at, "internal: the result of the function is gone"),
    }
}

/// What a task or a function holds that is not one of its statements.
fn is_declaration(n: &VNode) -> bool {
    matches!(
        n.kind(),
        VK::NAME
            | VK::DATA_TYPE
            | VK::PORT_LIST
            | VK::PORT_DECL
            | VK::DATA_DECL
            | VK::LOCAL_DECL
            | VK::END_LABEL
    )
}

/// How a statement of a constant function ends.
#[derive(PartialEq, Clone, Copy)]
enum Flow {
    Next,
    Break,
    Continue,
    Return,
}

/// A statement of a function in a constant expression.
fn kstmt(sc: &mut Scope, n: &VNode, steps: &mut u32) -> R<Flow> {
    let k = kids(n);
    *steps += 1;
    if *steps > 1_000_000 {
        return verr(sc, n, "this constant function does not end");
    }
    let set = |sc: &mut Scope, target: &VNode, v: i64| match target.kind() == VK::NAME_REF {
        true => match sc.syms.get_mut(target.text().to_string().trim()) {
            Some(Sym::Param(p)) => {
                *p = v;
                Ok(Flow::Next)
            }
            _ => verr(
                sc,
                target,
                "a constant function assigns its own variables only",
            ),
        },
        false => unsupported(sc, target, "this target in a constant function"),
    };
    // One round of a loop: whether the loop goes on.
    let round = |sc: &mut Scope, body: &VNode, steps: &mut u32| -> R<Option<Flow>> {
        Ok(match kstmt(sc, body, steps)? {
            Flow::Return => Some(Flow::Return),
            Flow::Break => Some(Flow::Next),
            _ => None,
        })
    };
    match (n.kind(), k.as_slice()) {
        (VK::NULL_STMT, _) => Ok(Flow::Next),
        (VK::BLOCK_STMT, _) => {
            for c in k.iter().filter(|c| !is_declaration(c)) {
                let flow = kstmt(sc, c, steps)?;
                if flow != Flow::Next {
                    return Ok(flow);
                }
            }
            Ok(Flow::Next)
        }
        (VK::EXPR_STMT, [e]) => kstmt(sc, e, steps),
        (VK::BLOCKING_ASSIGN | VK::ASSIGN_EXPR, [target, value]) => {
            let v = konst(sc, value)?;
            set(sc, target, v)
        }
        (VK::COMPOUND_ASSIGN | VK::POSTFIX_EXPR | VK::UNARY_EXPR, [target, ..])
            if step_op(n).is_some() =>
        {
            let (op, by) = step_op(n).unwrap();
            let (a, b) = (konst(sc, target)?, by.map_or(Ok(1), |b| konst(sc, &b))?);
            let v = match op {
                "+" => a.wrapping_add(b),
                "-" => a.wrapping_sub(b),
                "*" => a.wrapping_mul(b),
                "&" => a & b,
                "|" => a | b,
                "^" => a ^ b,
                "<<" | "<<<" => a.wrapping_shl(b as u32),
                ">>" | ">>>" => a.wrapping_shr(b as u32),
                _ => return unsupported(sc, n, "this assignment in a constant function"),
            };
            set(sc, target, v)
        }
        (VK::RETURN_STMT, _) => {
            if let Some(value) = k.first() {
                let v = konst(sc, value)?;
                let result = sc.ports.first().cloned().unwrap_or_default();
                sc.syms.insert(result, Sym::Param(v));
            }
            Ok(Flow::Return)
        }
        (VK::BREAK_STMT, _) => Ok(Flow::Break),
        (VK::CONTINUE_STMT, _) => Ok(Flow::Continue),
        (VK::IF_STMT, [cond, then, ..]) => {
            if konst(sc, cond)? != 0 {
                kstmt(sc, then, steps)
            } else if let Some(other) = k.get(2).and_then(|e| e.children().next()) {
                kstmt(sc, &other, steps)
            } else {
                Ok(Flow::Next)
            }
        }
        (VK::FOR_STMT, [init, cond, step, body]) => {
            if matches!(init.kind(), VK::DATA_DECL | VK::LOCAL_DECL) {
                // `for (int i = 0; ...)`.
                for d in init.children().filter(|c| c.kind() == VK::DECLARATOR) {
                    let value = d.children().filter(|c| c.kind() != VK::NAME).last();
                    let v = value.map_or(Ok(0), |v| konst(sc, &v))?;
                    sc.syms.extend(ident(&d).map(|name| (name, Sym::Param(v))));
                }
            } else {
                kstmt(sc, init, steps)?;
            }
            while konst(sc, cond)? != 0 {
                if let Some(end) = round(sc, body, steps)? {
                    return Ok(end);
                }
                kstmt(sc, step, steps)?;
            }
            Ok(Flow::Next)
        }
        (VK::WHILE_STMT, [cond, body]) => {
            while konst(sc, cond)? != 0 {
                if let Some(end) = round(sc, body, steps)? {
                    return Ok(end);
                }
            }
            Ok(Flow::Next)
        }
        _ => unsupported(sc, n, "this statement in a constant function"),
    }
}

/// The operator of `a += b`, `a++` or `--a`, and `b` when there is one.
fn step_op(n: &VNode) -> Option<(&'static str, Option<VNode>)> {
    const OPS: [&str; 12] = [
        "+", "-", "*", "/", "%", "&", "|", "^", "<<<", ">>>", "<<", ">>",
    ];
    let op = op_of(n);
    match n.kind() {
        VK::COMPOUND_ASSIGN => {
            let op = OPS.iter().find(|o| op.strip_suffix('=') == Some(o))?;
            Some((op, n.children().nth(1)))
        }
        VK::POSTFIX_EXPR | VK::UNARY_EXPR if op == "++" => Some(("+", None)),
        VK::POSTFIX_EXPR | VK::UNARY_EXPR if op == "--" => Some(("-", None)),
        _ => None,
    }
}

/// The `[left:right]` of a dimension.
fn dimension(sc: &Scope, n: Option<VNode>) -> R<(i64, i64)> {
    let Some(d) = n else { return Ok((0, 0)) };
    match kids(&d).as_slice() {
        [l, r] => Ok((konst(sc, l)?, konst(sc, r)?)),
        // `[n]`, of an array: 0 to n-1.
        [size] => Ok((0, konst(sc, size)? - 1)),
        _ => unsupported(sc, &d, "this dimension"),
    }
}

fn span(l: i64, r: i64) -> u32 {
    (l - r).unsigned_abs() as u32 + 1
}

/// What `scope.name` is, with `scope` an instance below this one, below one of those
/// above it, or from the top: `dut.ready`, `tb.dut.core.ready`.
/// shortcut: what is declared in the modules of Verilog, not in generate loops nor in VHDL.
fn hierarchical(sc: &Scope, n: &VNode) -> Option<Sym> {
    // The path of a scope: `a.b`, `gen[2].u`.
    fn path(sc: &Scope, n: &VNode) -> Option<String> {
        let k = kids(n);
        match n.kind() {
            VK::NAME | VK::NAME_REF => Some(n.text().to_string().trim().to_string()),
            VK::FIELD_EXPR => Some(format!("{}/{}", path(sc, k.first()?)?, toks(n).pop()?)),
            VK::INDEX_EXPR if k.len() == 2 => {
                Some(format!("{}[{}]", path(sc, &k[0])?, konst(sc, &k[1]).ok()?))
            }
            _ => None,
        }
    }
    let (scope, name) = (path(sc, &n.children().next()?)?, toks(n).pop()?);
    let name = name.as_str();
    let tree = sc.tree.borrow();
    let mut base = sc.path.as_str();
    loop {
        if let Some(found) = tree
            .get(&format!("{base}/{scope}"))
            .and_then(|s| s.get(name))
        {
            return Some(found.clone());
        }
        base = base.rsplit_once('/')?.0;
    }
}

fn signal(sc: &Scope, n: &VNode) -> R<Sig> {
    let name = n.text().to_string().trim().to_string();
    // `item.valid` is a member of a struct, or else a name in another instance.
    let base = n.children().next().filter(|b| {
        n.kind() == VK::FIELD_EXPR && matches!(b.kind(), VK::NAME_REF | VK::FIELD_EXPR)
    });
    if let Some(s) = base.and_then(|b| signal(sc, &b).ok())
        && !s.fields.is_empty()
    {
        let member = toks(n).pop().unwrap_or_default();
        let Some(f) = s.fields.iter().find(|f| f.name == member) else {
            return verr(sc, n, &format!("this struct has no member `{member}`"));
        };
        return Ok(Sig {
            off: s.off + f.off,
            w: f.ty.width(),
            inner: f.ty.inner,
            real: f.ty.real,
            text: f.ty.text,
            left: f.ty.range.0,
            right: f.ty.range.1,
            signed: f.ty.signed,
            fields: f.ty.fields,
            ..s
        });
    }
    let found = match n.kind() {
        VK::FIELD_EXPR => hierarchical(sc, n),
        _ => find(sc, &name),
    };
    match found {
        Some(Sym::Sig(s)) => Ok(s),
        Some(Sym::Param(_)) => verr(sc, n, &format!("`{name}` is a parameter, not a signal")),
        Some(Sym::Sub(_)) => verr(
            sc,
            n,
            &format!("`{name}` is a task or a function, not a signal"),
        ),
        Some(Sym::Type(_)) => verr(sc, n, &format!("`{name}` is a type, not a signal")),
        None => verr(sc, n, &format!("`{name}` is not declared")),
    }
}

/// The signal a name or select reads or writes, and the width of the selected part.
fn shape(sc: &Scope, n: &VNode) -> R<(Sig, u32)> {
    match n.kind() {
        VK::NAME | VK::NAME_REF | VK::FIELD_EXPR => signal(sc, n).map(|s| (s, s.w)),
        VK::INDEX_EXPR => {
            let k = kids(n);
            let (s, _) = shape(sc, &k[0])?;
            if s.elems > 0 {
                return Ok((s.element(), s.w));
            }
            let each = volume(s.inner);
            Ok(match (k.len(), has_tok(n, ":")) {
                (3, true) => {
                    let (left, right) = (konst(sc, &k[1])?, konst(sc, &k[2])?);
                    (Sig { left, right, ..s }, span(left, right) * each)
                }
                (3, false) => (s, konst(sc, &k[2])?.max(1) as u32 * each),
                _ => (s.bit(), each),
            })
        }
        _ => verr(sc, n, "expected a signal"),
    }
}

/// Whether the target of an assignment is a real variable.
fn lreal(sc: &Scope, lhs: &VNode) -> bool {
    lhs.kind() != VK::CONCAT_EXPR && shape(sc, lhs).is_ok_and(|s| s.0.real)
}

/// The width of the target of an assignment.
fn lwidth(sc: &Scope, lhs: &VNode) -> R<u32> {
    match lhs.kind() {
        VK::CONCAT_EXPR => lhs
            .children()
            .try_fold(0, |sum, c| Ok(sum + shape(sc, &c)?.1)),
        _ => Ok(shape(sc, lhs)?.1),
    }
}

fn is_system(n: &VNode, name: &str) -> bool {
    n.text().to_string().trim() == name
}

/// The width an expression has on its own, and whether it is signed.
fn width(sc: &Scope, n: &VNode) -> R<(u32, bool)> {
    let k = kids(n);
    if is_real(sc, n) {
        return Ok((64, true));
    }
    let both = |a: (u32, bool), b: (u32, bool)| (a.0.max(b.0), a.1 && b.1);
    match n.kind() {
        VK::LITERAL if n.text().to_string().trim_start().starts_with('"') => Ok((
            string_bits(&n.text().to_string()).len().max(8) as u32,
            false,
        )),
        VK::LITERAL
            if n.text().to_string().trim().len() == 2
                && n.text().to_string().trim().starts_with('\'') =>
        {
            Ok((1, false))
        }
        VK::CAST_EXPR => cast(sc, n).map(|(w, signed, _)| (w, signed)),
        VK::INSIDE_EXPR => Ok((1, false)),
        VK::LITERAL => match number(&n.text().to_string()) {
            Some((bits, signed)) => Ok((bits.len() as u32, signed)),
            None => unsupported(sc, n, "this literal"),
        },
        VK::NAME_REF
            if is_system(n, "$time") || is_system(n, "$realtime") || is_system(n, "$stime") =>
        {
            Ok((64, false))
        }
        VK::NAME_REF if is_system(n, "$random") => Ok((32, true)),
        VK::NAME_REF | VK::FIELD_EXPR => match find(sc, n.text().to_string().trim()) {
            Some(Sym::Param(v)) => {
                Ok(text_of(v).map_or((32, true), |t| (8 * t.len().max(1) as u32, false)))
            }
            _ => {
                let s = signal(sc, n)?;
                if s.elems > 0 {
                    return verr(sc, n, "a memory needs an index");
                }
                Ok((s.w, s.signed))
            }
        },
        VK::INDEX_EXPR => shape(sc, n).map(|(_, w)| (w, false)),
        VK::PAREN_EXPR if k.len() == 1 => width(sc, &k[0]),
        VK::UNARY_EXPR if k.len() == 1 => match op_of(n).as_str() {
            "-" | "+" | "~" => width(sc, &k[0]),
            _ => Ok((1, false)),
        },
        VK::BINARY_EXPR if k.len() == 2 => match op_of(n).as_str() {
            "+" | "-" | "*" | "/" | "%" | "&" | "|" | "^" | "~^" | "^~" => {
                Ok(both(width(sc, &k[0])?, width(sc, &k[1])?))
            }
            "<<" | ">>" | "<<<" | ">>>" | "**" => width(sc, &k[0]),
            _ => Ok((1, false)),
        },
        VK::CONDITIONAL_EXPR if k.len() == 3 => Ok(both(width(sc, &k[1])?, width(sc, &k[2])?)),
        VK::CONCAT_EXPR => k
            .iter()
            .try_fold(0, |sum, c| Ok(sum + width(sc, c)?.0))
            .map(|w| (w, false)),
        VK::REPLICATION_EXPR if k.len() == 2 => {
            Ok((konst(sc, &k[0])?.max(0) as u32 * width(sc, &k[1])?.0, false))
        }
        VK::CALL_EXPR => {
            let name = k
                .first()
                .map(|h| h.text().to_string().trim().to_string())
                .unwrap_or_default();
            let arg = kid(n, VK::ARG_LIST).and_then(|a| a.children().next());
            match (name.as_str(), arg) {
                ("$signed", Some(a)) => Ok((width(sc, &a)?.0, true)),
                ("$unsigned", Some(a)) => Ok((width(sc, &a)?.0, false)),
                (
                    "$clog2" | "$bits" | "$random" | "$test$plusargs" | "$value$plusargs"
                    | "$fopen",
                    _,
                ) => Ok((32, true)),
                ("$time" | "$stime" | "$realtobits", _) => Ok((64, false)),
                ("$rtoi", _) => Ok((32, true)),
                ("$sformatf", _) => Ok((8 * STRING as u32, false)),
                _ if let Some(Sym::Sub(decl)) = find(sc, &name) => {
                    let body = inner(sc, Some(&decl));
                    let ty = data_type(&body, kid(&decl, VK::DATA_TYPE).as_ref())?;
                    Ok((ty.width(), ty.signed))
                }
                _ => unsupported(sc, n, &format!("a call of `{name}`")),
            }
        }
        _ => unsupported(sc, n, "this expression"),
    }
}

/// `type'(value)`, `8'(value)`, `signed'(value)`: the width and sign it gives, and the value.
fn cast(sc: &Scope, n: &VNode) -> R<(u32, bool, VNode)> {
    let k = kids(n);
    let Some(value) = k.last().cloned() else {
        return unsupported(sc, n, "this cast");
    };
    let own = width(sc, &value)?;
    let (w, signed) = match (k[0].kind(), k[0].text().to_string().trim()) {
        _ if k.len() != 2 => return unsupported(sc, n, "this cast"),
        (VK::TYPE_EXPR, "signed") => (own.0, true),
        (VK::TYPE_EXPR, "unsigned") => (own.0, false),
        (VK::TYPE_EXPR, _) => {
            let t = data_type(sc, Some(&k[0]))?;
            (t.width(), t.signed)
        }
        (_, name) => match find(sc, name) {
            Some(Sym::Type(t)) => (t.width(), t.signed),
            _ => (konst(sc, &k[0])?.max(1) as u32, own.1),
        },
    };
    Ok((w, signed, value))
}

impl Fx<'_, '_, '_> {
    fn vconst(&mut self, bits: &[u8]) -> V {
        let p = self.cx.k.alloc(bits.len());
        // SAFETY: just allocated with this length.
        unsafe { std::slice::from_raw_parts_mut(p, bits.len()) }.copy_from_slice(bits);
        V::K(p as i64)
    }

    fn vresize(&mut self, src: V, from: u32, to: u32, signed: bool) -> V {
        if from == to {
            return src;
        }
        let dst = self.temp(to);
        self.call(
            rt::rt_num_resize as *const () as usize,
            &[
                dst,
                V::K(to as i64),
                src,
                V::K(from as i64),
                // Verilog drops the leftmost bits, sign included, when it shortens a value.
                V::K((signed && to > from) as i64),
            ],
        );
        dst
    }

    /// An expression as an integer: an index, a count, a delay.
    fn vint(&mut self, sc: &Scope, n: &VNode) -> R<V> {
        if let Ok(v) = konst(sc, n) {
            return Ok(V::K(v));
        }
        let (w, signed) = width(sc, n)?;
        let a = self.vev(sc, n, w, signed)?;
        Ok(self.call(
            rt::rt_num_to_int as *const () as usize,
            &[a, V::K(w as i64), V::K(signed as i64)],
        ))
    }

    /// An expression as an index: far out of range when it has unknown bits.
    fn vindex(&mut self, sc: &Scope, n: &VNode) -> R<V> {
        if let Ok(v) = konst(sc, n) {
            return Ok(V::K(v));
        }
        let (w, signed) = width(sc, n)?;
        let a = self.vev(sc, n, w, signed)?;
        Ok(self.call(
            rt::rt_vl_index as *const () as usize,
            &[a, V::K(w as i64), V::K(signed as i64)],
        ))
    }

    /// Whether an expression is true.
    fn vcond(&mut self, sc: &Scope, n: &VNode) -> R<V> {
        let (w, signed) = width(sc, n)?;
        let a = self.vev(sc, n, w, signed)?;
        Ok(self.call(rt::rt_vl_true as *const () as usize, &[a, V::K(w as i64)]))
    }

    /// Where a name or select is in its net.
    fn vsel(&mut self, sc: &Scope, n: &VNode) -> R<Sel> {
        if matches!(n.kind(), VK::NAME | VK::NAME_REF | VK::FIELD_EXPR) {
            let s = signal(sc, n)?;
            return Ok(Sel {
                sig: s,
                pos: V::K(s.off as i64),
                w: s.w,
                lo: s.off,
                hi: s.off + s.total(),
            });
        }
        let k = kids(n);
        if n.kind() != VK::INDEX_EXPR || k.len() < 2 {
            return verr(sc, n, "expected a signal");
        }
        let base = self.vsel(sc, &k[0])?;
        let s = base.sig;
        let down = s.left >= s.right;
        if s.elems > 0 {
            let i = self.vindex(sc, &k[1])?;
            let e = if s.aleft <= s.aright {
                self.ibin(Op::Sub, i, V::K(s.aleft))
            } else {
                self.ibin(Op::Sub, V::K(s.aleft), i)
            };
            let at = self.ibin(Op::Mul, e, V::K((s.w * volume(s.outer)) as i64));
            return Ok(Sel {
                sig: s.element(),
                pos: self.ibin(Op::Add, base.pos, at),
                w: s.w,
                ..base
            });
        }
        // The index of the leftmost selected bit, and how many bits.
        // With more dimensions, the index counts elements of `each` bits.
        let each = volume(s.inner);
        let mut part = s;
        let (first, w) = match (k.len(), has_tok(n, ":"), has_tok(n, "+:")) {
            (3, true, _) => {
                (part.left, part.right) = (konst(sc, &k[1])?, konst(sc, &k[2])?);
                (V::K(part.left), span(part.left, part.right))
            }
            (3, _, up) => {
                let (i, w) = (self.vindex(sc, &k[1])?, konst(sc, &k[2])?.max(1));
                // `[i +: w]` goes up from i, `[i -: w]` down from i.
                let first = match (up, down) {
                    (true, true) => self.ibin(Op::Add, i, V::K(w - 1)),
                    (false, false) => self.ibin(Op::Sub, i, V::K(w - 1)),
                    _ => i,
                };
                (first, w as u32)
            }
            _ => {
                part = s.bit();
                (self.vindex(sc, &k[1])?, 1)
            }
        };
        let rel = if down {
            self.ibin(Op::Sub, V::K(s.left), first)
        } else {
            self.ibin(Op::Sub, first, V::K(s.left))
        };
        let rel = self.ibin(Op::Mul, rel, V::K(each as i64));
        Ok(Sel {
            sig: part,
            pos: self.ibin(Op::Add, base.pos, rel),
            w: w * each,
            ..base
        })
    }

    /// The value of a name or select: its address.
    fn vread(&mut self, sc: &Scope, n: &VNode) -> R<V> {
        let sel = self.vsel(sc, n)?;
        if sel.sig.elems > 0 {
            return verr(sc, n, "a memory needs an index");
        }
        let cur = self.cx.k.nets[sel.sig.net as usize].cur as i64;
        match sel.pos {
            V::K(p) if p >= sel.lo as i64 && p + sel.w as i64 <= sel.hi as i64 => {
                self.reads.push((sel.sig.net, p as u32, sel.w));
                Ok(V::K(cur + p))
            }
            V::K(_) => Ok(self.vconst(&vec![X; sel.w as usize])),
            pos => {
                self.reads.push((sel.sig.net, sel.lo, sel.hi - sel.lo));
                let dst = self.temp(sel.w);
                self.call(
                    rt::rt_vl_sel as *const () as usize,
                    &[
                        dst,
                        V::K(cur),
                        pos,
                        V::K(sel.w as i64),
                        V::K(sel.lo as i64),
                        V::K(sel.hi as i64),
                    ],
                );
                Ok(dst)
            }
        }
    }

    /// The value of an expression as a real number: its 64 bits, as one word.
    fn vreal(&mut self, sc: &Scope, n: &VNode) -> R<V> {
        if let Some(x) = kreal(sc, n) {
            return Ok(V::K(x.to_bits() as i64));
        }
        if !is_real(sc, n) {
            let (w, s) = width(sc, n)?;
            let v = self.vev(sc, n, w, s)?;
            let args = [v, V::K(w as i64), V::K(s as i64)];
            return Ok(self.call(rt::rt_vl_to_real as *const () as usize, &args));
        }
        let k = kids(n);
        let name = k.first().map(|h| h.text().to_string()).unwrap_or_default();
        let args = kid(n, VK::ARG_LIST).map(|a| kids(&a)).unwrap_or_default();
        match (n.kind(), name.trim()) {
            (VK::NAME_REF, _) if is_system(n, "$realtime") => {
                Ok(self.call(rt::rt_vl_realtime as *const () as usize, &[]))
            }
            (VK::CALL_EXPR, "$realtime") => {
                Ok(self.call(rt::rt_vl_realtime as *const () as usize, &[]))
            }
            (VK::NAME_REF | VK::FIELD_EXPR | VK::INDEX_EXPR, _) => {
                let a = self.vread(sc, n)?;
                Ok(self.call(
                    rt::rt_vl_to_real as *const () as usize,
                    &[a, V::K(64), V::K(2)],
                ))
            }
            (VK::PAREN_EXPR, _) => self.vreal(sc, &k[0]),
            (VK::UNARY_EXPR, _) => {
                let a = self.vreal(sc, &k[0])?;
                match op_of(n).as_str() {
                    "-" => {
                        Ok(self.call(rt::rt_vl_rbin as *const () as usize, &[V::K(1), V::K(0), a]))
                    }
                    _ => Ok(a),
                }
            }
            (VK::BINARY_EXPR, _) => {
                let code = REAL_OPS.iter().position(|o| *o == op_of(n)).unwrap_or(0);
                let (a, b) = (self.vreal(sc, &k[0])?, self.vreal(sc, &k[1])?);
                Ok(self.call(
                    rt::rt_vl_rbin as *const () as usize,
                    &[V::K(code as i64), a, b],
                ))
            }
            (VK::CONDITIONAL_EXPR, _) => {
                // shortcut: both sides are computed; branch when one has an effect or a cost.
                let (cw, cs) = width(sc, &k[0])?;
                let c = self.vev(sc, &k[0], cw, cs)?;
                let c = self.call(rt::rt_vl_cond as *const () as usize, &[c, V::K(cw as i64)]);
                let (a, b) = (self.vreal(sc, &k[1])?, self.vreal(sc, &k[2])?);
                Ok(self.call(rt::rt_vl_rsel as *const () as usize, &[c, a, b]))
            }
            (VK::CALL_EXPR, "$itor") if args.len() == 1 => self.vreal(sc, &args[0]),
            (VK::CALL_EXPR, "$bitstoreal") if args.len() == 1 => {
                let v = self.vev(sc, &args[0], 64, false)?;
                Ok(self.call(
                    rt::rt_vl_to_real as *const () as usize,
                    &[v, V::K(64), V::K(2)],
                ))
            }
            (VK::CALL_EXPR, name) if rt::REAL_FNS.contains(&name) && !args.is_empty() => {
                let code = rt::REAL_FNS.iter().position(|f| *f == name).unwrap_or(0);
                let a = self.vreal(sc, &args[0])?;
                let b = args.get(1).map_or(Ok(V::K(0)), |b| self.vreal(sc, b))?;
                Ok(self.call(
                    rt::rt_vl_rfn as *const () as usize,
                    &[V::K(code as i64), a, b],
                ))
            }
            (VK::CALL_EXPR, name) if let Some(Sym::Sub(decl)) = find(sc, name) => {
                let Some(result) = self.vcall(sc, n, name, &decl, &args)? else {
                    return verr(sc, n, &format!("`{name}` is a task, it has no value"));
                };
                let at = V::K(self.cx.k.nets[result.net as usize].cur as i64 + result.off as i64);
                Ok(self.call(
                    rt::rt_vl_to_real as *const () as usize,
                    &[at, V::K(64), V::K(2)],
                ))
            }
            _ => unsupported(sc, n, "this expression as a real number"),
        }
    }

    /// The value to assign to `lw` bits, or to a real variable.
    fn vvalue(&mut self, sc: &Scope, rhs: &VNode, lw: u32, real: bool) -> R<V> {
        if real {
            let (x, dst) = (self.vreal(sc, rhs)?, self.temp(64));
            self.call(
                rt::rt_vl_from_real as *const () as usize,
                &[dst, V::K(64), x, V::K(2)],
            );
            return Ok(dst);
        }
        let (rw, rs) = width(sc, rhs)?;
        let m = lw.max(rw);
        let v = self.vev(sc, rhs, m, rs)?;
        Ok(self.vresize(v, m, lw, false))
    }

    /// The value of an expression as `w` bits, extended as `signed` says: the address of `w` bytes.
    fn vev(&mut self, sc: &Scope, n: &VNode, w: u32, signed: bool) -> R<V> {
        let k = kids(n);
        let len = V::K(w as i64);
        if is_real(sc, n) {
            // A real number where an integer is expected is rounded.
            let (x, dst) = (self.vreal(sc, n)?, self.temp(w));
            self.call(
                rt::rt_vl_from_real as *const () as usize,
                &[dst, len, x, V::K(0)],
            );
            return Ok(dst);
        }
        if let (VK::BINARY_EXPR, [a, b]) = (n.kind(), k.as_slice())
            && let Some(code) = COMPARE.iter().position(|o| *o == op_of(n))
            && (is_real(sc, a) || is_real(sc, b))
        {
            let (x, y) = (self.vreal(sc, a)?, self.vreal(sc, b)?);
            let v = self.call(
                rt::rt_vl_rcmp as *const () as usize,
                &[V::K(code as i64), x, y],
            );
            let dst = self.temp(w);
            self.call(rt::rt_num_from_int as *const () as usize, &[dst, len, v]);
            return Ok(dst);
        }
        if n.kind() == VK::CALL_EXPR && n.text().to_string().trim_start().starts_with("$sformatf") {
            let args = kid(n, VK::ARG_LIST).map(|a| kids(&a)).unwrap_or_default();
            let mark = self.call(rt::rt_msg_mark as *const () as usize, &[]);
            self.vformat(sc, n, &args)?;
            let dst = self.temp(w);
            self.call(rt::rt_vl_msg_bits as *const () as usize, &[mark, dst, len]);
            return Ok(dst);
        }
        if let VK::CALL_EXPR = n.kind()
            && let Some(name) = k.first().map(|h| h.text().to_string())
            && matches!(name.trim(), "$rtoi" | "$realtobits")
            && let Some(arg) = kid(n, VK::ARG_LIST).and_then(|a| a.children().next())
        {
            // `$rtoi` cuts the fraction off, and `$realtobits` gives the 64 bits as they are.
            let (x, own) = (
                self.vreal(sc, &arg)?,
                if name.trim() == "$rtoi" { 32 } else { 64 },
            );
            let dst = self.temp(own);
            let how = V::K(if own == 32 { 1 } else { 2 });
            self.call(
                rt::rt_vl_from_real as *const () as usize,
                &[dst, V::K(own as i64), x, how],
            );
            return Ok(self.vresize(dst, own, w, own == 32 && signed));
        }
        // An operand with a width of its own, then brought to `w` bits.
        let own = |fx: &mut Self, n: &VNode| -> R<(V, u32)> {
            let (ow, os) = width(sc, n)?;
            Ok((fx.vev(sc, n, ow, os)?, ow))
        };
        match n.kind() {
            VK::LITERAL if n.text().to_string().trim_start().starts_with('"') => {
                let bits = string_bits(&n.text().to_string());
                Ok(self.vconst(&resize(&bits, w, false)))
            }
            VK::LITERAL
                if n.text().to_string().trim().len() == 2
                    && n.text().to_string().trim().starts_with('\'') =>
            {
                // `'0`, `'1`, `'x`, `'z`: every bit, however wide the expression is.
                let bit = match n.text().to_string().trim() {
                    "'0" => 2,
                    "'1" => 3,
                    "'z" | "'Z" => Z,
                    _ => X,
                };
                Ok(self.vconst(&vec![bit; w as usize]))
            }
            VK::CAST_EXPR => {
                let (cw, cs, value) = cast(sc, n)?;
                let (a, aw) = own(self, &value)?;
                let a = self.vresize(a, aw, cw, width(sc, &value)?.1);
                Ok(self.vresize(a, cw, w, signed && cs))
            }
            VK::INSIDE_EXPR if k.len() == 2 => {
                // shortcut: as `===` with each value and as integers within each range, so an
                // unknown bit gives 0 and not X.
                let mut m = width(sc, &k[0])?;
                let bounds: Vec<VNode> = (k[1].children())
                    .flat_map(|c| match c.kind() {
                        VK::VALUE_RANGE => kids(&c),
                        _ => vec![c],
                    })
                    .collect();
                for b in &bounds {
                    let bw = width(sc, b)?;
                    m = (m.0.max(bw.0), m.1 && bw.1);
                }
                let a = self.vev(sc, &k[0], m.0, m.1)?;
                let to_int = rt::rt_num_to_int as *const () as usize;
                let size = [V::K(m.0 as i64), V::K(m.1 as i64)];
                let mut hits = V::K(0);
                for c in k[1].children() {
                    let hit = match (c.kind(), kids(&c).as_slice()) {
                        (VK::VALUE_RANGE, [low, high]) => {
                            let (low, high) =
                                (self.vev(sc, low, m.0, m.1)?, self.vev(sc, high, m.0, m.1)?);
                            let [a, low, high] =
                                [a, low, high].map(|v| self.call(to_int, &[v, size[0], size[1]]));
                            let (above, below) =
                                (self.ibin(Op::Ge, a, low), self.ibin(Op::Le, a, high));
                            self.ibin(Op::Mul, above, below)
                        }
                        _ => {
                            let v = self.vev(sc, &c, m.0, m.1)?;
                            self.call(
                                rt::rt_vl_case as *const () as usize,
                                &[a, v, size[0], V::K(0)],
                            )
                        }
                    };
                    hits = self.ibin(Op::Add, hits, hit);
                }
                let any = self.ibin(Op::Gt, hits, V::K(0));
                let dst = self.temp(w);
                self.call(rt::rt_num_from_int as *const () as usize, &[dst, len, any]);
                Ok(dst)
            }
            VK::LITERAL => {
                let (bits, s) = number(&n.text().to_string())
                    .ok_or(())
                    .or_else(|()| unsupported(sc, n, "this literal"))?;
                // `'bx` is X, and `'bz` Z, however wide the expression is.
                let unknown = n.text().to_string().trim_start().starts_with('\'')
                    && matches!(bits.first(), Some(&X) | Some(&Z));
                Ok(self.vconst(&resize(&bits, w, s && signed || unknown)))
            }
            VK::NAME_REF | VK::CALL_EXPR
                if n.text().to_string().trim_start().starts_with("$time")
                    || is_system(n, "$realtime")
                    || is_system(n, "$stime") =>
            {
                // Rounded to the unit of `timescale.
                let unit = self.cx.k.vl_scale.0.max(1) as i64;
                let now = self.call(rt::rt_now as *const () as usize, &[]);
                let now = self.ibin(Op::Add, now, V::K(unit / 2));
                let t = self.ibin(Op::Div, now, V::K(unit));
                let dst = self.temp(64);
                self.call(
                    rt::rt_num_from_int as *const () as usize,
                    &[dst, V::K(64), t],
                );
                Ok(self.vresize(dst, 64, w, false))
            }
            VK::NAME_REF | VK::CALL_EXPR
                if n.text().to_string().trim_start().starts_with("$random") =>
            {
                if let Some(seed) = kid(n, VK::ARG_LIST).and_then(|a| a.children().next()) {
                    return unsupported(sc, &seed, "a seed for `$random`");
                }
                let v = self.call(rt::rt_vl_random as *const () as usize, &[]);
                let dst = self.temp(32);
                self.call(
                    rt::rt_num_from_int as *const () as usize,
                    &[dst, V::K(32), v],
                );
                Ok(self.vresize(dst, 32, w, signed))
            }
            VK::CALL_EXPR if n.text().to_string().trim_start().starts_with("$fopen") => {
                let args = kid(n, VK::ARG_LIST).map(|a| kids(&a)).unwrap_or_default();
                let text = |a: Option<&VNode>| a.and_then(|a| konst(sc, a).ok()).and_then(text_of);
                let Some(path) = text(args.first()) else {
                    return verr(sc, n, "`$fopen` needs the name of a file, as a text");
                };
                // Without a mode, the file is one bit of a set of files to write to.
                let mode = match text(args.get(1))
                    .as_deref()
                    .map(|m| m.trim_end_matches('b'))
                {
                    None => 0,
                    Some("w") => 1,
                    Some("a") => 2,
                    Some(_) => return unsupported(sc, n, "a file opened to read"),
                };
                let at = self.vconst(path.as_bytes());
                let v = self.call(
                    rt::rt_vl_fopen as *const () as usize,
                    &[at, V::K(path.len() as i64), V::K(mode)],
                );
                let dst = self.temp(32);
                self.call(
                    rt::rt_num_from_int as *const () as usize,
                    &[dst, V::K(32), v],
                );
                Ok(self.vresize(dst, 32, w, signed))
            }
            VK::NAME_REF | VK::FIELD_EXPR => match find(sc, n.text().to_string().trim()) {
                Some(Sym::Param(v)) => Ok(self.vconst(&param_bits(v, w))),
                _ => {
                    let s = signal(sc, n)?;
                    let a = self.vread(sc, n)?;
                    Ok(self.vresize(a, s.w, w, signed && s.signed))
                }
            },
            VK::INDEX_EXPR => {
                let (_, sw) = shape(sc, n)?;
                let a = self.vread(sc, n)?;
                Ok(self.vresize(a, sw, w, false))
            }
            VK::PAREN_EXPR if k.len() == 1 => self.vev(sc, &k[0], w, signed),
            VK::UNARY_EXPR if k.len() == 1 => {
                let dst = self.temp(w);
                match op_of(n).as_str() {
                    "+" => return self.vev(sc, &k[0], w, signed),
                    "~" => {
                        let a = self.vev(sc, &k[0], w, signed)?;
                        self.call(rt::rt_vec_not as *const () as usize, &[dst, a, len]);
                    }
                    "-" => {
                        let a = self.vev(sc, &k[0], w, signed)?;
                        let zero = self.vconst(&vec![2; w as usize]);
                        self.call(
                            rt::rt_vl_arith as *const () as usize,
                            &[V::K(1), dst, zero, a, len, V::K(signed as i64)],
                        );
                    }
                    op => {
                        let Some(code) = ["&", "|", "^", "~&", "~|", "~^", "!"]
                            .iter()
                            .position(|o| *o == op || op == "^~" && *o == "~^")
                        else {
                            return unsupported(sc, n, &format!("the operator `{op}`"));
                        };
                        let (a, aw) = own(self, &k[0])?;
                        self.call(
                            rt::rt_vl_reduce as *const () as usize,
                            &[V::K(code as i64), dst, len, a, V::K(aw as i64)],
                        );
                    }
                }
                Ok(dst)
            }
            VK::BINARY_EXPR if k.len() == 2 => {
                let dst = self.temp(w);
                let op = op_of(n);
                let arith = ["+", "-", "*", "/", "%"].iter().position(|o| *o == op);
                let compare = ["==", "!=", "<", "<=", ">", ">=", "===", "!=="]
                    .iter()
                    .position(|o| *o == op);
                let table = match op.as_str() {
                    "&" | "&&" => Some(&rt::AND),
                    "|" | "||" => Some(&rt::OR),
                    "^" => Some(&rt::XOR),
                    "~^" | "^~" => Some(&rt::XNOR),
                    _ => None,
                };
                if let Some(code) = arith {
                    let (a, b) = (
                        self.vev(sc, &k[0], w, signed)?,
                        self.vev(sc, &k[1], w, signed)?,
                    );
                    self.call(
                        rt::rt_vl_arith as *const () as usize,
                        &[V::K(code as i64), dst, a, b, len, V::K(signed as i64)],
                    );
                } else if let Some(code) = compare {
                    let ((lw, ls), (rw, rs)) = (width(sc, &k[0])?, width(sc, &k[1])?);
                    let (m, s) = (lw.max(rw), ls && rs);
                    let (a, b) = (self.vev(sc, &k[0], m, s)?, self.vev(sc, &k[1], m, s)?);
                    self.call(
                        rt::rt_vl_cmp as *const () as usize,
                        &[
                            V::K(code as i64),
                            dst,
                            len,
                            a,
                            b,
                            V::K(m as i64),
                            V::K(s as i64),
                        ],
                    );
                } else if op == "&&" || op == "||" {
                    // Each side as one bit: whether it is not zero.
                    let (ta, tb) = (self.temp(w), self.temp(w));
                    for (side, t) in [(&k[0], ta), (&k[1], tb)] {
                        let (a, aw) = own(self, side)?;
                        self.call(
                            rt::rt_vl_reduce as *const () as usize,
                            &[V::K(7), t, len, a, V::K(aw as i64)],
                        );
                    }
                    self.call(
                        rt::rt_vec_logic as *const () as usize,
                        &[V::K(table.unwrap().as_ptr() as i64), dst, ta, tb, len],
                    );
                } else if let Some(table) = table {
                    let (a, b) = (
                        self.vev(sc, &k[0], w, signed)?,
                        self.vev(sc, &k[1], w, signed)?,
                    );
                    self.call(
                        rt::rt_vec_logic as *const () as usize,
                        &[V::K(table.as_ptr() as i64), dst, a, b, len],
                    );
                } else if matches!(op.as_str(), "<<" | "<<<" | ">>" | ">>>") {
                    let a = self.vev(sc, &k[0], w, signed)?;
                    let (by, bw) = own(self, &k[1])?;
                    let (code, arithmetic) =
                        (op.starts_with('>') as i64, (op == ">>>" && signed) as i64);
                    self.call(
                        rt::rt_vl_shift as *const () as usize,
                        &[
                            V::K(code),
                            dst,
                            a,
                            len,
                            V::K(arithmetic),
                            by,
                            V::K(bw as i64),
                        ],
                    );
                } else {
                    return unsupported(sc, n, &format!("the operator `{op}`"));
                }
                Ok(dst)
            }
            VK::CONDITIONAL_EXPR if k.len() == 3 => {
                // An unknown condition gives both values, merged bit by bit.
                let dst = self.temp(w);
                let (cw, cs) = width(sc, &k[0])?;
                let c = self.vev(sc, &k[0], cw, cs)?;
                let c = self.call(rt::rt_vl_cond as *const () as usize, &[c, V::K(cw as i64)]);
                let (yes, then, no, done) = (
                    self.b.create_block(),
                    self.b.create_block(),
                    self.b.create_block(),
                    self.b.create_block(),
                );
                let not_false = self.ibin(Op::Ne, c, V::K(0));
                self.branch(not_false, yes, then);
                self.b.switch_to_block(yes);
                let v = self.vev(sc, &k[1], w, signed)?;
                self.call(rt::rt_copy as *const () as usize, &[dst, v, len]);
                self.jump_to_new(then);
                let not_true = self.ibin(Op::Ne, c, V::K(1));
                self.branch(not_true, no, done);
                self.b.switch_to_block(no);
                let v = self.vev(sc, &k[2], w, signed)?;
                let (merge, copy) = (self.b.create_block(), self.b.create_block());
                let unknown = self.ibin(Op::Eq, c, V::K(2));
                self.branch(unknown, merge, copy);
                self.b.switch_to_block(merge);
                self.call(rt::rt_vl_merge as *const () as usize, &[dst, v, len]);
                self.b.ins().jump(done, &[]);
                self.b.switch_to_block(copy);
                self.call(rt::rt_copy as *const () as usize, &[dst, v, len]);
                self.jump_to_new(done);
                Ok(dst)
            }
            VK::CONCAT_EXPR | VK::REPLICATION_EXPR => {
                let (total, _) = width(sc, n)?;
                let dst = self.temp(total);
                let (times, parts) = match n.kind() {
                    VK::REPLICATION_EXPR if k.len() == 2 => {
                        (konst(sc, &k[0])?.max(0), vec![k[1].clone()])
                    }
                    _ => (1, k),
                };
                let mut at = 0;
                for _ in 0..times {
                    for part in &parts {
                        let (v, pw) = own(self, part)?;
                        let to = self.ibin(Op::Add, dst, V::K(at));
                        self.call(rt::rt_copy as *const () as usize, &[to, v, V::K(pw as i64)]);
                        at += pw as i64;
                    }
                }
                Ok(self.vresize(dst, total, w, false))
            }
            VK::CALL_EXPR => {
                let name = k
                    .first()
                    .map(|h| h.text().to_string().trim().to_string())
                    .unwrap_or_default();
                let arg = kid(n, VK::ARG_LIST).and_then(|a| a.children().next());
                match (name.as_str(), arg) {
                    ("$signed" | "$unsigned", Some(a)) => {
                        let (v, aw) = own(self, &a)?;
                        Ok(self.vresize(v, aw, w, signed && name == "$signed"))
                    }
                    ("$clog2" | "$bits", _) => Ok(self.vconst(&bits_of(konst(sc, n)? as i128, w))),
                    // Whether `vsim +name...` was given: known now.
                    ("$test$plusargs", Some(a)) => {
                        let prefix = unescape(&a.text().to_string());
                        let given = self.cx.vl.plusargs.iter().any(|p| p.starts_with(&prefix));
                        Ok(self.vconst(&bits_of(given as i128, w)))
                    }
                    // `$value$plusargs("NAME=%d", variable)`: the value of `vsim +NAME=...`.
                    ("$value$plusargs", Some(a)) => {
                        let args = kid(n, VK::ARG_LIST).map(|a| kids(&a)).unwrap_or_default();
                        let format = unescape(&a.text().to_string());
                        let (Some((prefix, kind)), [_, target]) =
                            (format.split_once('%'), &args[..])
                        else {
                            return verr(
                                sc,
                                n,
                                "expected `$value$plusargs(\"NAME=%d\", variable)`",
                            );
                        };
                        let given = self
                            .cx
                            .vl
                            .plusargs
                            .iter()
                            .find_map(|p| p.strip_prefix(prefix));
                        let Some(text) = given.map(String::from) else {
                            return Ok(self.vconst(&vec![2; w as usize]));
                        };
                        let tw = shape(sc, target)?.1;
                        let based = |base: char| number(&format!("{tw}'{base}{text}")).map(|n| n.0);
                        let bits = match kind.trim_start_matches('0').to_ascii_lowercase().as_str()
                        {
                            "d" => text.parse().ok().map(|v| bits_of(v, tw)),
                            "h" | "x" => based('h'),
                            "b" => based('b'),
                            "o" => based('o'),
                            "s" => Some(resize(&string_bits(&text), tw, false)),
                            _ => return unsupported(sc, n, &format!("the format `%{kind}`")),
                        };
                        let Some(bits) = bits else {
                            return verr(
                                sc,
                                n,
                                &format!("+{prefix}{text} is not a `%{kind}` value"),
                            );
                        };
                        let value = self.vconst(&bits);
                        self.vstore(sc, target, value, 0)?;
                        Ok(self.vconst(&bits_of(1, w)))
                    }
                    _ if let Some(Sym::Sub(decl)) = find(sc, &name) => {
                        let args = kid(n, VK::ARG_LIST).map(|a| kids(&a)).unwrap_or_default();
                        let Some(result) = self.vcall(sc, n, &name, &decl, &args)? else {
                            return verr(sc, n, &format!("`{name}` is a task, it has no value"));
                        };
                        let at = V::K(self.cx.k.nets[result.net as usize].cur as i64);
                        Ok(self.vresize(at, result.w, w, signed && result.signed))
                    }
                    _ => unsupported(sc, n, &format!("a call of `{name}`")),
                }
            }
            _ => unsupported(sc, n, "this expression"),
        }
    }

    /// Assigns `w` bytes at `val` to a name, a select or a concatenation of them.
    /// `how`: 0 a blocking assignment, 1 a nonblocking one, 2 a continuous one.
    fn vstore(&mut self, sc: &Scope, lhs: &VNode, val: V, how: u8) -> R<()> {
        if lhs.kind() == VK::CONCAT_EXPR {
            let mut at = 0;
            for part in lhs.children() {
                let from = self.ibin(Op::Add, val, V::K(at));
                at += shape(sc, &part)?.1 as i64;
                self.vstore(sc, &part, from, how)?;
            }
            return Ok(());
        }
        let sel = self.vsel(sc, lhs)?;
        if sel.sig.elems > 0 {
            return verr(sc, lhs, "a memory needs an index");
        }
        let net = sel.sig.net;
        let k = &mut self.cx.k;
        let drv = match how {
            // A continuous assignment drives its part of the net; the drivers of a net are resolved.
            2 => {
                let V::K(pos) = sel.pos else {
                    return unsupported(
                        sc,
                        lhs,
                        "a continuous assignment to a part chosen at run time",
                    );
                };
                let drv = *self.drv.entry(net).or_insert_with(|| k.add_driver(net));
                k.drive(drv, pos as usize, pos as usize + sel.w as usize);
                if self.cx.vl.after.is_some() {
                    // Until the first value arrives, the net has that of a driver that has none.
                    // SAFETY: `rt_vl_in` below has these bytes within the net.
                    let cur = unsafe { k.nets[net as usize].cur.add(pos as usize) };
                    if pos >= sel.lo as i64 && pos as u32 + sel.w <= sel.hi {
                        unsafe { std::slice::from_raw_parts_mut(cur, sel.w as usize) }.fill(X);
                    }
                }
                drv
            }
            _ => {
                let drv = *self
                    .cx
                    .vl
                    .drv
                    .entry(net)
                    .or_insert_with(|| k.add_driver(net));
                // The whole signal, as a part of the net may belong to VHDL.
                k.drive(drv, sel.lo as usize, sel.hi as usize);
                drv
            }
        };
        let (go, skip) = (self.b.create_block(), self.b.create_block());
        let inside = self.call(
            rt::rt_vl_in as *const () as usize,
            &[
                sel.pos,
                V::K(sel.w as i64),
                V::K(sel.lo as i64),
                V::K(sel.hi as i64),
            ],
        );
        self.branch(inside, go, skip);
        self.b.switch_to_block(go);
        let after = self.cx.vl.after;
        match (how, after) {
            // A nonblocking assignment with a delay keeps those on their way; a continuous
            // one with a delay drops them, as a pulse shorter than the delay is not seen.
            (1, _) | (2, Some(_)) => self.call(
                rt::rt_assign as *const () as usize,
                &[
                    V::K(drv as i64),
                    sel.pos,
                    val,
                    V::K(sel.w as i64),
                    after.unwrap_or(V::K(0)),
                    V::K(if how == 1 && after.is_some() { 2 } else { 0 }),
                ],
            ),
            _ => self.call(
                rt::rt_vl_set as *const () as usize,
                &[V::K(drv as i64), sel.pos, val, V::K(sel.w as i64)],
            ),
        };
        self.jump_to_new(skip);
        Ok(())
    }

    /// A blocking assignment of `val` to a whole signal.
    fn vset(&mut self, s: Sig, val: V) {
        let k = &mut self.cx.k;
        let drv = *self
            .cx
            .vl
            .drv
            .entry(s.net)
            .or_insert_with(|| k.add_driver(s.net));
        k.drive(drv, s.off as usize, (s.off + s.w) as usize);
        self.call(
            rt::rt_vl_set as *const () as usize,
            &[V::K(drv as i64), V::K(s.off as i64), val, V::K(s.w as i64)],
        );
    }

    /// The variables that a block, a task or a function declares, if `decl` is a declaration:
    /// signals of this place in the code, given their initial value each time it runs.
    fn vlocals(&mut self, sc: &Scope, inner: &mut Scope, decl: &VNode) -> R<()> {
        if !matches!(decl.kind(), VK::DATA_DECL | VK::LOCAL_DECL) {
            return Ok(());
        }
        let ty = data_type(sc, kid(decl, VK::DATA_TYPE).as_ref())?;
        let (ty, signed) = (Type { var: true, ..ty }, ty.signed);
        for v in decl.children().filter(|c| c.kind() == VK::DECLARATOR) {
            let Some(name) = ident(&v) else {
                return verr(sc, &v, "a declaration without a name");
            };
            if let Some(dim) = kid(&v, VK::DIMENSION) {
                return unsupported(sc, &dim, "a memory declared in a block");
            }
            let sig = new_signal(self.cx, sc, "", ty, &[]);
            if let Some(init) = v.children().filter(|c| c.kind() != VK::NAME).last() {
                let value = match sig.real {
                    true => self.vvalue(sc, &init, 64, true)?,
                    false => self.vev(sc, &init, sig.w, signed)?,
                };
                self.vset(sig, value);
            }
            inner.syms.insert(name, Sym::Sig(sig));
        }
        Ok(())
    }

    /// A call of a task or a function, expanded in place. Its arguments and variables are
    /// signals of this call; gives the one that holds the result of a function.
    /// shortcut: the body sees the names of the caller, and a subprogram cannot call itself.
    fn vcall(
        &mut self,
        sc: &Scope,
        at: &VNode,
        name: &str,
        decl: &VNode,
        args: &[VNode],
    ) -> R<Option<Sig>> {
        let name = name.rsplit("::").next().unwrap_or(name).trim();
        let mut inner = inner(sc, Some(decl));
        inner.syms.remove(name);
        let local =
            |fx: &mut Self, inner: &mut Scope, name: String, ty: Option<&VNode>| -> R<Sig> {
                let ty = Type {
                    var: true,
                    ..data_type(inner, ty)?
                };
                let sig = new_signal(fx.cx, sc, "", ty, &[]);
                inner.syms.insert(name, Sym::Sig(sig));
                Ok(sig)
            };
        let result = match decl.kind() {
            VK::FUNCTION_DECL => Some(local(
                self,
                &mut inner,
                name.to_string(),
                kid(decl, VK::DATA_TYPE).as_ref(),
            )?),
            _ => None,
        };
        // The arguments: `input a, b;` in the body, or `(input a, output b)` after the name.
        let mut formals = vec![];
        let listed = kid(decl, VK::PORT_LIST)
            .map(|l| kids(&l))
            .unwrap_or_default();
        let mut last: Option<VNode> = None;
        for d in listed
            .iter()
            .chain(kids(decl).iter())
            .filter(|c| matches!(c.kind(), VK::PORT | VK::PORT_DECL))
        {
            if d.kind() == VK::PORT_DECL || !toks(d).is_empty() || kid(d, VK::DATA_TYPE).is_some() {
                last = Some(d.clone());
            }
            let ty = last.as_ref().unwrap_or(d);
            let dir = ["output", "inout"]
                .into_iter()
                .find(|dir| has_tok(ty, dir))
                .unwrap_or("input");
            let names: Vec<VNode> = if d.kind() == VK::PORT {
                vec![d.clone()]
            } else {
                d.children()
                    .filter(|c| c.kind() == VK::DECLARATOR)
                    .collect()
            };
            for n in names {
                let formal = ident(&n)
                    .ok_or(())
                    .or_else(|()| verr(sc, &n, "an argument without a name"))?;
                formals.push((
                    dir,
                    local(self, &mut inner, formal, kid(ty, VK::DATA_TYPE).as_ref())?,
                ));
            }
        }
        if formals.len() != args.len() {
            return verr(
                sc,
                at,
                &format!(
                    "`{name}` takes {} arguments, {} are given",
                    formals.len(),
                    args.len()
                ),
            );
        }
        for d in decl
            .children()
            .filter(|c| matches!(c.kind(), VK::DATA_DECL | VK::LOCAL_DECL))
        {
            let outer = self::inner(&inner, None);
            self.vlocals(&outer, &mut inner, &d)?;
        }
        for ((dir, formal), arg) in formals.iter().zip(args) {
            if *dir != "output" {
                let v = self.vvalue(sc, arg, formal.w, formal.real)?;
                self.vset(*formal, v);
            }
        }
        let end = self.b.create_block();
        self.cx.vl.returns.push((result, end));
        // A `break` in the subprogram is not for a loop around the call.
        let loops = std::mem::take(&mut self.cx.vl.loops);
        self.deeper(1);
        for stmt in decl.children().filter(|c| !is_declaration(c)) {
            self.vstmt(&inner, &stmt)?;
        }
        self.cx.vl.loops = loops;
        self.cx.vl.returns.pop();
        self.jump_to_new(end);
        self.deeper(-1);
        for ((dir, formal), arg) in formals.iter().zip(args) {
            if *dir != "input" {
                let at = V::K(self.cx.k.nets[formal.net as usize].cur as i64);
                let aw = shape(sc, arg)?.1;
                let v = self.vresize(at, formal.w, aw, formal.signed);
                self.vstore(sc, arg, v, 0)?;
            }
        }
        Ok(result)
    }

    fn vassign(&mut self, sc: &Scope, lhs: &VNode, rhs: &VNode, how: u8) -> R<()> {
        let lw = lwidth(sc, lhs)?;
        let v = self.vvalue(sc, rhs, lw, lreal(sc, lhs))?;
        self.vstore(sc, lhs, v, how)
    }

    /// Suspends until one of the events of `@(...)`.
    fn vevent(&mut self, sc: &Scope, control: &VNode) -> R<()> {
        let (mut sens, mut edges) = (vec![], vec![]);
        for e in control.children().filter(|c| c.kind() == VK::EVENT_EXPR) {
            let Some(target) = e.children().next() else {
                continue;
            };
            let sel = self.vsel(sc, &target)?;
            let V::K(pos) = sel.pos else {
                return unsupported(sc, &e, "an event on a part chosen at run time");
            };
            let edge = has_tok(&e, "posedge") || has_tok(&e, "negedge");
            // An edge is that of the rightmost bit.
            let (at, len) = if edge {
                (pos as u32 + sel.w - 1, 1)
            } else {
                (pos as u32, sel.sig.total().max(sel.w))
            };
            sens.push((sel.sig.net, at, len));
            if edge {
                edges.push((sel.sig.net, at, has_tok(&e, "posedge")));
            }
        }
        if sens.is_empty() {
            return unsupported(sc, control, "this event control");
        }
        self.wait(Some(sens), None, V::K(-1))?;
        self.cx.k.waits.last_mut().unwrap().edges = edges;
        Ok(())
    }

    fn vdelay(&mut self, sc: &Scope, delay: &VNode) -> R<()> {
        let fs = self.vdelay_fs(sc, delay)?;
        self.wait(Some(vec![]), None, fs)
    }

    /// The time of `#delay`, in femtoseconds.
    fn vdelay_fs(&mut self, sc: &Scope, delay: &VNode) -> R<V> {
        let unit = self.cx.k.vl_scale.0 as i64;
        let fs = match delay.children().next() {
            Some(e) if is_real(sc, &e) => {
                let x = self.vreal(sc, &e)?;
                self.call(rt::rt_vl_rdelay as *const () as usize, &[x, V::K(unit)])
            }
            Some(e) => {
                let v = self.vint(sc, &e)?;
                self.ibin(Op::Mul, v, V::K(unit))
            }
            None => {
                let text = toks(delay)
                    .into_iter()
                    .find(|t| t != "#")
                    .unwrap_or_default();
                let v: f64 = text
                    .replace('_', "")
                    .parse()
                    .ok()
                    .ok_or(())
                    .or_else(|()| unsupported(sc, delay, "this delay"))?;
                V::K((v * unit as f64).round() as i64)
            }
        };
        Ok(fs)
    }

    /// `$display` and `$write`.
    /// `to`: the file of `$fdisplay` and `$fwrite`.
    fn vdisplay(&mut self, sc: &Scope, n: &VNode, args: &[VNode], to: Option<V>) -> R<()> {
        self.vformat(sc, n, args)?;
        let name = n.text().to_string();
        let newline = !["$write", "$fwrite"]
            .iter()
            .any(|w| name.trim_start().starts_with(w));
        let severity = ["$info", "$warning", "$error", "$fatal"]
            .iter()
            .position(|w| name.trim_start().starts_with(w));
        match severity {
            // As a report of VHDL: with the time and the place, and counted.
            Some(severity) => self.call(
                rt::rt_report as *const () as usize,
                &[V::K(severity as i64), V::K(self.cx.k.locs.len() as i64 - 1)],
            ),
            None => self.call(
                rt::rt_vl_print as *const () as usize,
                &[V::K(newline as i64), to.unwrap_or(V::K(1))],
            ),
        };
        Ok(())
    }

    /// Adds the text that the arguments of `$display` make to the message.
    fn vformat(&mut self, sc: &Scope, n: &VNode, args: &[VNode]) -> R<()> {
        let text = |fx: &mut Self, t: &str| {
            let at = fx.vconst(t.as_bytes());
            fx.call(
                rt::rt_msg_str as *const () as usize,
                &[at, V::K(t.len() as i64)],
            );
        };
        let value = |fx: &mut Self, a: &VNode, kind: char, plain: bool| -> R<()> {
            if a.text().to_string().trim_start().starts_with('"') {
                text(fx, &unescape(&a.text().to_string()));
                return Ok(());
            }
            let (w, s) = width(sc, a)?;
            let v = fx.vev(sc, a, w, s)?;
            // `%s` of a vector that is no `string` prints a space for each zero at its left.
            let s = if kind == 's' { !is_text(sc, a) } else { s };
            fx.call(
                rt::rt_vl_msg as *const () as usize,
                &[
                    V::K(kind as i64),
                    v,
                    V::K(w as i64),
                    V::K(s as i64),
                    V::K(plain as i64),
                ],
            );
            Ok(())
        };
        let real = |fx: &mut Self, a: &VNode, kind: char, wide: i64, digits: i64| -> R<()> {
            let x = fx.vreal(sc, a)?;
            let args = [V::K(kind as i64), x, V::K(wide), V::K(digits)];
            fx.call(rt::rt_vl_msg_real as *const () as usize, &args);
            Ok(())
        };
        let mut rest = args.iter();
        while let Some(a) = rest.next() {
            if !a.text().to_string().trim_start().starts_with('"') {
                let string = is_text(sc, a);
                match is_real(sc, a) {
                    true => real(self, a, 'g', 0, -1)?,
                    false => value(self, a, if string { 's' } else { 'd' }, false)?,
                }
                continue;
            }
            let format = unescape(&a.text().to_string());
            let (mut literal, mut chars) = (String::new(), format.chars());
            while let Some(c) = chars.next() {
                if c != '%' {
                    literal.push(c);
                    continue;
                }
                let mut spec = chars.next().unwrap_or('%');
                let plain = spec == '0';
                // `%8.3f`: the width and the digits after the point.
                let mut size = String::new();
                while spec.is_ascii_digit() || spec == '.' {
                    size.push(spec);
                    spec = chars.next().unwrap_or('d');
                }
                let (wide, digits) = size.split_once('.').unwrap_or((&size, ""));
                let (wide, digits) = (wide.parse().unwrap_or(0), digits.parse().unwrap_or(-1));
                match spec.to_ascii_lowercase() {
                    '%' => literal.push('%'),
                    'm' => literal.push_str(&sc.path.trim_start_matches('/').replace('/', ".")),
                    kind @ ('d' | 'h' | 'x' | 'b' | 'o' | 't' | 's' | 'c') => {
                        text(self, &std::mem::take(&mut literal));
                        let Some(arg) = rest.next() else {
                            return verr(sc, n, "more formats than values");
                        };
                        value(self, arg, kind, plain)?;
                    }
                    kind @ ('f' | 'g' | 'e') => {
                        text(self, &std::mem::take(&mut literal));
                        let Some(arg) = rest.next() else {
                            return verr(sc, n, "more formats than values");
                        };
                        real(self, arg, kind, wide, digits)?;
                    }
                    other => return unsupported(sc, n, &format!("the format `%{other}`")),
                }
            }
            text(self, &literal);
        }
        Ok(())
    }

    /// The statements of `begin ... end`, after its declarations.
    fn vblock(&mut self, sc: &Scope, k: &[VNode]) -> R<()> {
        let statements = k.iter().filter(|c| !is_declaration(c));
        if !k
            .iter()
            .any(|c| matches!(c.kind(), VK::DATA_DECL | VK::LOCAL_DECL))
        {
            return statements.clone().try_for_each(|c| self.vstmt(sc, c));
        }
        let mut inner = inner(sc, None);
        for d in k {
            self.vlocals(sc, &mut inner, d)?;
        }
        statements.clone().try_for_each(|c| self.vstmt(&inner, c))
    }

    fn vstmt(&mut self, sc: &Scope, n: &VNode) -> R<()> {
        let k = kids(n);
        if !matches!(n.kind(), VK::BLOCK_STMT | VK::NULL_STMT) {
            let (file, line) = place(sc, n);
            self.cx.k.locs.push(format!("{file}({line})"));
            self.breakable(self.cx.k.locs.len() as i64 - 1);
        }
        match n.kind() {
            VK::NULL_STMT => Ok(()),
            VK::BLOCK_STMT if let Some(label) = kid(n, VK::END_LABEL) => {
                // A named block: `disable` of its name goes to its end.
                let label = label.text().to_string();
                let label = label.trim_start_matches(':').trim().to_string();
                let end = self.b.create_block();
                self.cx.vl.blocks.push((label, end));
                let done = self.vblock(sc, &k);
                self.cx.vl.blocks.pop();
                done?;
                self.jump_to_new(end);
                Ok(())
            }
            VK::BLOCK_STMT => self.vblock(sc, &k),
            VK::DISABLE_STMT if k.len() == 1 => {
                let name = k[0].text().to_string();
                let Some(end) = self.cx.vl.blocks.iter().rev().find(|b| b.0 == name.trim()) else {
                    return unsupported(sc, n, "`disable` of what is not a block around it");
                };
                self.b.ins().jump(end.1, &[]);
                let dead = self.b.create_block();
                self.b.switch_to_block(dead);
                Ok(())
            }
            VK::EVENT_TRIGGER if k.len() == 1 => {
                // An event is a variable that `->` flips.
                let s = signal(sc, &k[0])?;
                let v = self.vread(sc, &k[0])?;
                let dst = self.temp(1);
                self.call(
                    rt::rt_vl_reduce as *const () as usize,
                    &[V::K(6), dst, V::K(1), v, V::K(1)],
                );
                self.vset(s, dst);
                Ok(())
            }
            VK::NONBLOCKING_ASSIGN if k.len() == 3 && k[1].kind() == VK::DELAY => {
                self.cx.vl.after = Some(self.vdelay_fs(sc, &k[1])?);
                let done = self.vassign(sc, &k[0], &k[2], 1);
                self.cx.vl.after = None;
                done
            }
            VK::BLOCKING_ASSIGN
                if k.len() == 3 && matches!(k[1].kind(), VK::DELAY | VK::EVENT_CONTROL) =>
            {
                // `a = #2 b;`: the value of now, kept in a variable of this place while the
                // process waits.
                let lw = lwidth(sc, &k[0])?;
                let v = self.vvalue(sc, &k[2], lw, lreal(sc, &k[0]))?;
                let ty = Type {
                    var: true,
                    ..Type::bits(lw, false)
                };
                let kept = new_signal(self.cx, sc, "", ty, &[]);
                self.vset(kept, v);
                match k[1].kind() {
                    VK::DELAY => self.vdelay(sc, &k[1])?,
                    _ => self.vevent(sc, &k[1])?,
                }
                let cur = self.cx.k.nets[kept.net as usize].cur as i64;
                self.vstore(sc, &k[0], V::K(cur), 0)
            }
            VK::BLOCKING_ASSIGN | VK::NONBLOCKING_ASSIGN | VK::ASSIGN_EXPR if k.len() == 2 => {
                self.vassign(sc, &k[0], &k[1], (n.kind() == VK::NONBLOCKING_ASSIGN) as u8)
            }
            VK::EXPR_STMT if k.len() == 1 && step_op(&k[0]).is_some() => self.vstmt(sc, &k[0]),
            VK::COMPOUND_ASSIGN | VK::POSTFIX_EXPR | VK::UNARY_EXPR
                if !k.is_empty() && step_op(n).is_some() =>
            {
                // `a += b`, `a++`: `a = a + b`.
                let (op, by) = step_op(n).unwrap();
                let (lw, ls) = width(sc, &k[0])?;
                let (rw, rs) = by.as_ref().map_or(Ok((1, ls)), |b| width(sc, b))?;
                let shift = op.starts_with('<') || op.starts_with('>');
                let (m, s) = if shift {
                    (lw, ls)
                } else {
                    (lw.max(rw), ls && rs)
                };
                let a = self.vev(sc, &k[0], m, s)?;
                let b = match &by {
                    Some(b) if shift => self.vev(sc, b, rw, rs)?,
                    Some(b) => self.vev(sc, b, m, s)?,
                    None => self.vconst(&bits_of(1, m)),
                };
                let (dst, len) = (self.temp(m), V::K(m as i64));
                let arith = ["+", "-", "*", "/", "%"].iter().position(|o| *o == op);
                if let Some(code) = arith {
                    self.call(
                        rt::rt_vl_arith as *const () as usize,
                        &[V::K(code as i64), dst, a, b, len, V::K(s as i64)],
                    );
                } else if shift {
                    let (right, arithmetic) = (op.starts_with('>'), op == ">>>" && s);
                    self.call(
                        rt::rt_vl_shift as *const () as usize,
                        &[
                            V::K(right as i64),
                            dst,
                            a,
                            len,
                            V::K(arithmetic as i64),
                            b,
                            V::K(rw as i64),
                        ],
                    );
                } else {
                    let table = match op {
                        "&" => &rt::AND,
                        "|" => &rt::OR,
                        _ => &rt::XOR,
                    };
                    self.call(
                        rt::rt_vec_logic as *const () as usize,
                        &[V::K(table.as_ptr() as i64), dst, a, b, len],
                    );
                }
                let v = self.vresize(dst, m, lw, false);
                self.vstore(sc, &k[0], v, 0)
            }
            VK::BREAK_STMT | VK::CONTINUE_STMT | VK::RETURN_STMT => {
                let vl = &self.cx.vl;
                let target = match n.kind() {
                    VK::RETURN_STMT => vl.returns.last().map(|r| r.1),
                    VK::BREAK_STMT => vl.loops.last().map(|l| l.1),
                    _ => vl.loops.last().map(|l| l.0),
                };
                let Some(target) = target else {
                    return verr(sc, n, "there is nothing to leave here");
                };
                let result = vl.returns.last().and_then(|r| r.0);
                if let (VK::RETURN_STMT, Some(value), Some(result)) = (n.kind(), k.first(), result)
                {
                    let v = self.vvalue(sc, value, result.w, result.real)?;
                    self.vset(result, v);
                }
                // What follows in the block is never reached.
                self.b.ins().jump(target, &[]);
                let dead = self.b.create_block();
                self.b.switch_to_block(dead);
                Ok(())
            }
            VK::IMMEDIATE_ASSERT if !k.is_empty() => {
                let c = self.vcond(sc, &k[0])?;
                let (yes, no, done) = (
                    self.b.create_block(),
                    self.b.create_block(),
                    self.b.create_block(),
                );
                self.branch(c, yes, no);
                self.b.switch_to_block(yes);
                if let Some(pass) = k.get(1).filter(|p| p.kind() != VK::ELSE_CLAUSE) {
                    self.vstmt(sc, pass)?;
                }
                self.b.ins().jump(done, &[]);
                self.b.switch_to_block(no);
                match kid(n, VK::ELSE_CLAUSE).and_then(|e| e.children().next()) {
                    Some(other) => self.vstmt(sc, &other)?,
                    None => {
                        let text = self.vconst(b"Assertion error.");
                        self.call(rt::rt_msg_str as *const () as usize, &[text, V::K(16)]);
                        self.call(
                            rt::rt_report as *const () as usize,
                            &[V::K(2), V::K(self.cx.k.locs.len() as i64 - 1)],
                        );
                    }
                }
                self.jump_to_new(done);
                Ok(())
            }
            VK::FORK_STMT => {
                if k.iter()
                    .any(|c| matches!(c.kind(), VK::DATA_DECL | VK::LOCAL_DECL))
                {
                    return unsupported(sc, n, "a declaration in a `fork`");
                }
                // Each branch is a process of its own, which a variable starts and which sets
                // another when it is done.
                let bit = Type {
                    var: true,
                    zero: true,
                    ..Type::bits(1, false)
                };
                let mut dones = vec![];
                for branch in k.iter().filter(|c| !is_declaration(c)) {
                    let start = new_signal(self.cx, sc, "", bit, &[]);
                    let done = new_signal(self.cx, sc, "", bit, &[]);
                    let (zero, one) = (self.vconst(&[2]), self.vconst(&[3]));
                    self.vset(done, zero);
                    self.vset(start, one);
                    let seen = (inner(sc, None), branch.clone(), start, done);
                    self.cx.vl.forks.push(seen);
                    dones.push(done);
                }
                let words = toks(n);
                if words.iter().any(|w| w == "join_none") || dones.is_empty() {
                    return Ok(());
                }
                // `join` waits for all of them and `join_any` for one.
                let any = words.iter().any(|w| w == "join_any");
                let (check, wait, end) = (
                    self.b.create_block(),
                    self.b.create_block(),
                    self.b.create_block(),
                );
                self.jump_to_new(check);
                let all = self.temp(dones.len() as u32);
                for (i, d) in dones.iter().enumerate() {
                    let cur = self.cx.k.nets[d.net as usize].cur as i64 + d.off as i64;
                    let at = self.ibin(Op::Add, all, V::K(i as i64));
                    self.call(rt::rt_copy as *const () as usize, &[at, V::K(cur), V::K(1)]);
                }
                let dst = self.temp(1);
                self.call(
                    rt::rt_vl_reduce as *const () as usize,
                    &[
                        V::K(any as i64),
                        dst,
                        V::K(1),
                        all,
                        V::K(dones.len() as i64),
                    ],
                );
                let c = self.call(rt::rt_vl_true as *const () as usize, &[dst, V::K(1)]);
                self.branch(c, end, wait);
                self.b.switch_to_block(wait);
                let sens = dones.iter().map(|d| (d.net, d.off, 1)).collect();
                self.wait(Some(sens), None, V::K(-1))?;
                self.b.ins().jump(check, &[]);
                self.b.switch_to_block(end);
                Ok(())
            }
            VK::IF_STMT if k.len() >= 2 => {
                let c = self.vcond(sc, &k[0])?;
                let (yes, no, done) = (
                    self.b.create_block(),
                    self.b.create_block(),
                    self.b.create_block(),
                );
                self.branch(c, yes, no);
                self.b.switch_to_block(yes);
                self.vstmt(sc, &k[1])?;
                self.b.ins().jump(done, &[]);
                self.b.switch_to_block(no);
                if let Some(other) = k.get(2).and_then(|e| e.children().next()) {
                    self.vstmt(sc, &other)?;
                }
                self.jump_to_new(done);
                Ok(())
            }
            VK::CASE_STMT if !k.is_empty() => {
                let mode = ["case", "casez", "casex"]
                    .iter()
                    .position(|m| has_tok(n, m))
                    .unwrap_or(0) as i64;
                let items: Vec<&VNode> = k[1..]
                    .iter()
                    .filter(|c| c.kind() == VK::CASE_ITEM)
                    .collect();
                // Every expression of the case has the width of the widest.
                let mut m = width(sc, &k[0])?;
                for e in items.iter().flat_map(|i| {
                    kids(i)
                        .split_last()
                        .map(|(_, labels)| labels.to_vec())
                        .unwrap_or_default()
                }) {
                    let w = width(sc, &e)?;
                    m = (m.0.max(w.0), m.1 && w.1);
                }
                let sel = self.vev(sc, &k[0], m.0, m.1)?;
                let done = self.b.create_block();
                let mut default = None;
                for item in items {
                    let parts = kids(item);
                    let Some((body, labels)) = parts.split_last() else {
                        continue;
                    };
                    if labels.is_empty() {
                        default = Some(body.clone());
                        continue;
                    }
                    let (hit, next) = (self.b.create_block(), self.b.create_block());
                    for label in labels {
                        let v = self.vev(sc, label, m.0, m.1)?;
                        let eq = self.call(
                            rt::rt_vl_case as *const () as usize,
                            &[sel, v, V::K(m.0 as i64), V::K(mode)],
                        );
                        let more = self.b.create_block();
                        self.branch(eq, hit, more);
                        self.b.switch_to_block(more);
                    }
                    self.b.ins().jump(next, &[]);
                    self.b.switch_to_block(hit);
                    self.vstmt(sc, body)?;
                    self.b.ins().jump(done, &[]);
                    self.b.switch_to_block(next);
                }
                if let Some(body) = default {
                    self.vstmt(sc, &body)?;
                }
                self.jump_to_new(done);
                Ok(())
            }
            VK::FOR_STMT | VK::WHILE_STMT | VK::REPEAT_STMT | VK::FOREVER_STMT => {
                // `for (int i = 0; ...)`: the variable is of the loop.
                let mut scope = inner(sc, None);
                let declares = n.kind() == VK::FOR_STMT
                    && (k.first())
                        .is_some_and(|i| matches!(i.kind(), VK::DATA_DECL | VK::LOCAL_DECL));
                if declares {
                    self.vlocals(sc, &mut scope, &k[0])?;
                }
                let sc = if declares { &scope } else { sc };
                let (head, next, exit) = (
                    self.b.create_block(),
                    self.b.create_block(),
                    self.b.create_block(),
                );
                let (cond, step, body) = match (n.kind(), k.as_slice()) {
                    (VK::FOR_STMT, [init, cond, step, body]) => {
                        if !declares {
                            self.vstmt(sc, init)?;
                        }
                        (Some(cond), Some(step), body)
                    }
                    (VK::WHILE_STMT, [cond, body]) => (Some(cond), None, body),
                    (VK::FOREVER_STMT, [body]) => (None, None, body),
                    (VK::REPEAT_STMT, [count, body]) => {
                        // The count lives in memory: the body may suspend the process.
                        let left = V::K(self.cx.k.alloc(8) as i64);
                        let times = self.vint(sc, count)?;
                        self.store(left, 0, &WORD, times);
                        self.jump_to_new(head);
                        let now = self.load_at(left, &WORD);
                        let go = self.b.create_block();
                        let more = self.ibin(Op::Gt, now, V::K(0));
                        self.branch(more, go, exit);
                        self.b.switch_to_block(go);
                        let less = self.ibin(Op::Sub, now, V::K(1));
                        self.store(left, 0, &WORD, less);
                        self.cx.vl.loops.push((head, exit));
                        self.vstmt(sc, body)?;
                        self.cx.vl.loops.pop();
                        self.b.ins().jump(next, &[]);
                        self.b.switch_to_block(next);
                        self.b.ins().jump(head, &[]);
                        self.b.switch_to_block(exit);
                        return Ok(());
                    }
                    _ => return unsupported(sc, n, "this loop"),
                };
                self.jump_to_new(head);
                if let Some(cond) = cond {
                    let c = self.vcond(sc, cond)?;
                    let go = self.b.create_block();
                    self.branch(c, go, exit);
                    self.b.switch_to_block(go);
                }
                self.cx.vl.loops.push((next, exit));
                self.vstmt(sc, body)?;
                self.cx.vl.loops.pop();
                self.jump_to_new(next);
                if let Some(step) = step {
                    self.vstmt(sc, step)?;
                }
                self.b.ins().jump(head, &[]);
                self.b.switch_to_block(exit);
                Ok(())
            }
            VK::TIMED_STMT if k.len() == 2 => {
                match k[0].kind() {
                    VK::DELAY => self.vdelay(sc, &k[0])?,
                    VK::EVENT_CONTROL if kid(&k[0], VK::EVENT_EXPR).is_none() => {
                        // shortcut: `@*` runs the statement, then waits on what it read: once more
                        // than Verilog at time 0, which changes nothing for combinational code.
                        let mark = self.reads.len();
                        self.vstmt(sc, &k[1])?;
                        let reads = self.reads.split_off(mark);
                        return self.wait(Some(reads), None, V::K(-1));
                    }
                    VK::EVENT_CONTROL => self.vevent(sc, &k[0])?,
                    _ => return unsupported(sc, n, "this timing control"),
                }
                self.vstmt(sc, &k[1])
            }
            VK::WAIT_STMT if !k.is_empty() => {
                let (check, wait, done) = (
                    self.b.create_block(),
                    self.b.create_block(),
                    self.b.create_block(),
                );
                self.jump_to_new(check);
                let mark = self.reads.len();
                let c = self.vcond(sc, &k[0])?;
                let reads = self.reads.split_off(mark);
                self.branch(c, done, wait);
                self.b.switch_to_block(wait);
                self.wait(Some(reads), None, V::K(-1))?;
                self.b.ins().jump(check, &[]);
                self.b.switch_to_block(done);
                k.get(1).map_or(Ok(()), |body| self.vstmt(sc, body))
            }
            VK::EXPR_STMT if k.len() == 1 => {
                let call = &k[0];
                let name = call
                    .children()
                    .next()
                    .map(|h| h.text().to_string().trim().to_string())
                    .unwrap_or(call.text().to_string().trim().to_string());
                let args = kid(call, VK::ARG_LIST)
                    .map(|a| kids(&a))
                    .unwrap_or_default();
                match name.as_str() {
                    "$display" | "$write" | "$strobe" | "$info" | "$warning" | "$error" => {
                        self.vdisplay(sc, n, &args, None)
                    }
                    "$fdisplay" | "$fwrite" | "$fstrobe" if !args.is_empty() => {
                        let to = self.vint(sc, &args[0])?;
                        self.vdisplay(sc, n, &args[1..], Some(to))
                    }
                    "$sformat" | "$swrite" if !args.is_empty() => {
                        let lw = lwidth(sc, &args[0])?;
                        let mark = self.call(rt::rt_msg_mark as *const () as usize, &[]);
                        self.vformat(sc, n, &args[1..])?;
                        let dst = self.temp(lw);
                        let to = [mark, dst, V::K(lw as i64)];
                        self.call(rt::rt_vl_msg_bits as *const () as usize, &to);
                        self.vstore(sc, &args[0], dst, 0)
                    }
                    "$fclose" if args.len() == 1 => {
                        let file = self.vint(sc, &args[0])?;
                        self.call(rt::rt_vl_fclose as *const () as usize, &[file]);
                        Ok(())
                    }
                    "$monitor" => {
                        // A process of its own prints, once this variable says so.
                        let ty = Type {
                            var: true,
                            zero: true,
                            ..Type::bits(1, false)
                        };
                        let flag = new_signal(self.cx, sc, "", ty, &[]);
                        let one = self.vconst(&[3]);
                        self.vset(flag, one);
                        let seen = (inner(sc, None), n.clone(), args, flag);
                        self.cx.vl.monitors.push(seen);
                        Ok(())
                    }
                    "$fatal" => {
                        // `$fatal(1, "text", ...)`: the number is how much `$finish` says.
                        let numbered = args
                            .first()
                            .is_some_and(|a| !a.text().to_string().trim_start().starts_with('"'));
                        self.vdisplay(sc, n, &args[numbered as usize..], None)?;
                        self.wait(Some(vec![]), None, V::K(-1))
                    }
                    "$finish" | "$stop" => {
                        self.call(rt::rt_finish as *const () as usize, &[]);
                        self.wait(Some(vec![]), None, V::K(-1))
                    }
                    // Every signal is in the waveform file that `vcd file` asks for.
                    "$dumpfile" | "$dumpvars" | "$timeformat" | "$fflush" => Ok(()),
                    "$readmemh" | "$readmemb" => {
                        let [file, memory, range @ ..] = args.as_slice() else {
                            return verr(sc, n, &format!("`{name}` needs a file and a memory"));
                        };
                        let Some(path) = text_of(konst(sc, file)?) else {
                            return verr(sc, file, "the name of the file must be a text");
                        };
                        let s = signal(sc, memory)?;
                        if s.elems == 0 {
                            return verr(sc, memory, "this is not a memory");
                        }
                        if !s.outer.is_empty() {
                            return unsupported(sc, memory, "a memory of several dimensions here");
                        }
                        let k = &mut self.cx.k;
                        let drv = *self
                            .cx
                            .vl
                            .drv
                            .entry(s.net)
                            .or_insert_with(|| k.add_driver(s.net));
                        let (lo, hi) = (s.off as usize, (s.off + s.total()) as usize);
                        k.drive(drv, lo, hi);
                        k.mems.push(rt::Mem {
                            drv,
                            off: s.off,
                            w: s.w,
                            bounds: (s.aleft, s.aright),
                            file: path,
                            hex: name == "$readmemh",
                        });
                        let mem = V::K(k.mems.len() as i64 - 1);
                        // The first and last address, when given.
                        let mut ends = [V::K(i64::MIN); 2];
                        for (end, given) in ends.iter_mut().zip(range) {
                            *end = self.vint(sc, given)?;
                        }
                        self.call(
                            rt::rt_vl_readmem as *const () as usize,
                            &[mem, ends[0], ends[1]],
                        );
                        Ok(())
                    }
                    _ if let Some(Sym::Sub(decl)) = find(sc, &name) => {
                        self.vcall(sc, n, &name, &decl, &args).map(|_| ())
                    }
                    _ => unsupported(sc, n, &format!("`{name}`")),
                }
            }
            _ => unsupported(sc, n, "this statement"),
        }
    }
}

/// Parses a file as it is simulated: `options` are the `+incdir+` and `+define+` of `vlog`.
/// Gives the tree with its macros expanded and its included files in place, or the errors.
/// The option `vdbg run` gives a Verilog file for each of the `define_files` of `vfl.toml`:
/// a header whose macros every file starts with. Not one of `vlog`'s.
pub(crate) const DEFINE_FILE: &str = "+vfl_define_file+";

pub(super) fn read(
    path: &std::path::Path,
    options: &[String],
) -> Result<(VNode, Rc<Lines>), Vec<String>> {
    let (mut dirs, mut defines, mut define_files) = (vec![], vec![], vec![]);
    // An included file is looked for next to the file first.
    dirs.extend(path.parent().map(|d| d.to_path_buf()));
    for o in options {
        if let Some(d) = o.strip_prefix("+incdir+") {
            dirs.extend(d.split('+').map(std::path::PathBuf::from));
        } else if let Some(d) = o.strip_prefix("+define+") {
            defines.extend(d.split('+').map(String::from));
        } else if let Some(f) = o.strip_prefix(DEFINE_FILE) {
            define_files.push(f);
        }
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| vec![format!("cannot read `{}`: {e}", path.display())])?;
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("v");
    let standard =
        vfl_verilog_syntax::default_standard_for_extension(extension).unwrap_or_default();
    // Where each included file was found, by the name written after `include.
    // shortcut: a file included by an included file is looked for in the same places, not
    // next to the latter.
    let found = std::cell::RefCell::new(HashMap::<String, Rc<str>>::new());
    let include = |name: &str| {
        let file = dirs.iter().map(|d| d.join(name)).find(|p| p.is_file())?;
        let text = std::fs::read_to_string(&file).ok()?;
        let file = file.display().to_string().into();
        found.borrow_mut().insert(name.to_string(), file);
        Some(text)
    };
    let mut options = vfl_verilog_syntax::Options {
        standard,
        defines: &defines,
        include: Some(&include),
        predefined: None,
    };
    // The headers of vfl's `define_files`, as vfl reads them: their macros hold the defines.
    // A file that cannot be read defines nothing, as in vfl.
    let texts: Vec<String> = (define_files.iter())
        .filter_map(|f| std::fs::read_to_string(f).ok())
        .collect();
    let predefined =
        (!define_files.is_empty()).then(|| vfl_verilog_syntax::predefine(&texts, &options));
    if let Some(predefined) = &predefined {
        options.defines = &[];
        options.predefined = Some(predefined);
    }
    let parsed = vfl_verilog_syntax::parse_compiled(&text, &options);
    let line_of = |offset: usize| text[..offset.min(text.len())].matches('\n').count() as u32 + 1;
    // vfl reports an error at the place of the file, and names the included file it is in.
    let at = |offset: usize| format!("{}({})", path.display(), line_of(offset));
    let mut errors: Vec<String> = (parsed.errors().iter())
        .map(|e| format!("{}: {}", at(e.range.start().into()), e.message))
        .collect();
    errors.extend(parsed.missing_includes().iter().map(|(name, r)| {
        format!(
            "{}: cannot find the included file `{name}`",
            at(r.start().into())
        )
    }));
    if !errors.is_empty() {
        return Err(errors);
    }
    // The file and the line of each line of the expanded code: that of its first token.
    let mut lines = vec![];
    let (main, found) = (Rc::<str>::from(path.display().to_string()), found.borrow());
    let mut start = 0;
    for line in parsed
        .expanded()
        .map_or("", |e| e.text())
        .split_inclusive('\n')
    {
        let expanded = parsed.expanded().expect("it has text");
        let first = start + (line.len() - line.trim_start().len()).min(line.len() - 1);
        let at = vfl_verilog_syntax::TextSize::from(first as u32);
        lines.push(match expanded.included(at) {
            Some((name, line)) => (found.get(name).unwrap_or(&main).clone(), line + 1),
            None => {
                let range = vfl_verilog_syntax::TextRange::at(at, 1.into());
                (main.clone(), line_of(expanded.range(range).start().into()))
            }
        });
        start += line.len();
    }
    Ok((parsed.expanded_syntax(), Rc::new(lines)))
}

/// The names of the modules of a file.
pub(super) fn modules_of(root: &VNode) -> Vec<String> {
    let modules = root.descendants().filter(|n| n.kind() == VK::MODULE_DECL);
    modules.filter_map(|m| ident(&m)).collect()
}

/// Reads the modules of a file and its `timescale.
pub(super) fn load(cx: &mut Cx, path: &std::path::Path, options: &[String]) -> R<()> {
    let (root, lines) = read(path, options).map_err(|mut e| e.remove(0))?;
    let unit = |t: &str| -> Option<u64> {
        let t = t.trim();
        let digits = t.trim_end_matches(|c: char| c.is_ascii_alphabetic());
        let scale = [
            ("fs", 1),
            ("ps", 1_000),
            ("ns", 1_000_000),
            ("us", 1_000_000_000),
            ("ms", 1_000_000_000_000),
            ("s", 1_000_000_000_000_000),
        ];
        Some(
            digits.trim().parse::<u64>().ok()?
                * scale.iter().find(|(u, _)| *u == &t[digits.len()..])?.1,
        )
    };
    // shortcut: one `timescale for the whole design, the first one read; keep one per module when they differ.
    for d in root
        .descendants_with_tokens()
        .filter_map(|e| e.into_token())
        .filter(|t| t.kind() == VK::DIRECTIVE)
    {
        if let (Some((u, p)), true) = (
            d.text().trim_start_matches("`timescale").split_once('/'),
            d.text().starts_with("`timescale") && cx.k.vl_scale.0 == 0,
        ) && let (Some(u), Some(p)) = (unit(u), unit(p))
        {
            cx.k.vl_scale = (u, p);
        }
    }
    // Whether real numbers need a thought at all: a word of the text may be one.
    let text = root.text().to_string();
    let real = ["real", "$itor"].iter().any(|w| text.contains(w))
        || rt::REAL_FNS.iter().any(|f| text.contains(f))
        || root
            .descendants_with_tokens()
            .any(|t| t.kind() == VK::REAL_NUMBER);
    ANY_REAL.with(|any| any.set(any.get() || real));
    for m in root.descendants().filter(|n| n.kind() == VK::MODULE_DECL) {
        if let Some(name) = ident(&m) {
            let file = path.display().to_string();
            cx.vl.modules.insert(name, (m, file, lines.clone()));
        }
    }
    // What each package declares, under `::name`: a package comes before what uses it.
    // shortcut: constants, types and subprograms; no variables in a package.
    for p in root.children().filter(|n| n.kind() == VK::PACKAGE_DECL) {
        let mut sc = Scope {
            syms: HashMap::new(),
            ports: vec![],
            file: path.display().to_string(),
            lines: lines.clone(),
            tree: cx.vl.tree.clone(),
            path: format!("::{}", ident(&p).unwrap_or_default()),
        };
        for i in p.children() {
            match i.kind() {
                VK::NAME | VK::END_LABEL => {}
                VK::PARAM_DECL => param(&mut sc, &i, &HashMap::new())?,
                VK::TYPEDEF_DECL => typedef(&mut sc, &i)?,
                VK::PACKAGE_IMPORT => import(&mut sc, &i)?,
                VK::TASK_DECL | VK::FUNCTION_DECL => {
                    sc.syms
                        .extend(ident(&i).map(|name| (name, Sym::Sub(i.clone()))));
                }
                other => return unsupported(&sc, &i, &format!("this package item ({other:?})")),
            }
        }
        sc.tree.borrow_mut().insert(sc.path, sc.syms);
    }
    Ok(())
}

fn new_signal(
    cx: &mut Cx,
    sc: &Scope,
    name: &str,
    ty: Type,
    // The dimensions of a memory.
    dims: &[(i64, i64)],
) -> Sig {
    let (aleft, aright) = dims.first().copied().unwrap_or((0, 0));
    let elems = dims.first().map_or(0, |d| span(d.0, d.1));
    let outer: &'static [(i64, i64)] = match dims {
        [] | [_] => &[],
        [_, rest @ ..] => rest.to_vec().leak(),
    };
    let (left, right) = ty.range;
    let fill = match (ty.zero, ty.var) {
        (true, _) => 2,
        (false, true) => X,
        (false, false) => Z,
    };
    let w = ty.width();
    let len = (w * elems.max(1) * volume(outer)) as usize;
    let net = cx.k.add_net(len, true);
    // SAFETY: `cur` was just allocated with this length.
    unsafe { std::slice::from_raw_parts_mut(cx.k.nets[net as usize].cur, len) }.fill(fill);
    // shortcut: memories are not in the waveform file.
    if elems == 0 && !name.is_empty() {
        cx.k.add_probe(rt::Probe {
            name: format!("{}/{name}", sc.path),
            net,
            off: 0,
            len,
            kind: Kind::Logic,
            left,
            down: left >= right,
            signed: ty.signed,
        });
    }
    if elems != 0 && !name.is_empty() {
        // A memory: read by element.
        cx.k.arrays.push(rt::Array {
            name: format!("{}/{name}", sc.path),
            net,
            off: 0,
            elem: w as usize,
            count: (elems * volume(outer)) as usize,
            left: aleft,
            down: aleft >= aright,
            kind: Kind::Logic,
        });
    }
    Sig {
        net,
        off: 0,
        w,
        left,
        right,
        signed: ty.signed,
        elems,
        aleft,
        aright,
        fields: ty.fields,
        inner: ty.inner,
        outer,
        real: ty.real,
        text: ty.text,
    }
}

/// The type of a declaration or port.
fn data_type(sc: &Scope, ty: Option<&VNode>) -> R<Type> {
    let Some(ty) = ty else {
        return Ok(Type::bits(1, false));
    };
    let words = toks(ty);
    let has = |word: &str| words.iter().any(|t| t == word);
    let dim = kid(ty, VK::DIMENSION);
    // The dimensions after the first.
    let inner: &'static [(i64, i64)] = ty
        .children()
        .filter(|c| c.kind() == VK::DIMENSION)
        .skip(1)
        .map(|d| dimension(sc, Some(d)))
        .collect::<R<Vec<_>>>()?
        .leak();
    if let Some(e) = kid(ty, VK::ENUM_TYPE) {
        // An `int` unless it has a type of its own.
        let base = match kid(&e, VK::DATA_TYPE) {
            Some(base) => data_type(sc, Some(&base))?,
            None => Type {
                zero: true,
                ..Type::bits(32, true)
            },
        };
        return Ok(Type { var: true, ..base });
    }
    if let Some(st) = kid(ty, VK::STRUCT_TYPE) {
        if !has_tok(&st, "packed") || has_tok(&st, "union") {
            return unsupported(sc, &st, "a struct that is not packed, or a union");
        }
        let (mut fields, mut off, mut zero) = (vec![], 0, true);
        for m in st.children().filter(|c| c.kind() == VK::STRUCT_MEMBER) {
            let mt = data_type(sc, kid(&m, VK::DATA_TYPE).as_ref())?;
            for d in m.children().filter(|c| c.kind() == VK::DECLARATOR) {
                let name = ident(&d)
                    .ok_or(())
                    .or_else(|()| verr(sc, &d, "a member without a name"))?;
                fields.push(Field {
                    name: name.leak(),
                    off,
                    ty: mt,
                });
                off += mt.width();
                zero &= mt.zero;
            }
        }
        return Ok(Type {
            var: true,
            zero,
            fields: fields.leak(),
            ..Type::bits(off.max(1), has_tok(&st, "signed"))
        });
    }
    if let Some(name) = kid(ty, VK::NAME_REF) {
        let name = name.text().to_string().trim().to_string();
        return match find(sc, &name) {
            // `word_t [3:0]`: so many of the type.
            // shortcut: the members of a struct are not seen through such an array.
            Some(Sym::Type(t)) if dim.is_some() => {
                let mut all = inner.to_vec();
                all.push(t.range);
                all.extend(t.inner);
                Ok(Type {
                    range: dimension(sc, dim)?,
                    inner: all.leak(),
                    fields: &[],
                    ..t
                })
            }
            Some(Sym::Type(t)) => Ok(t),
            _ => verr(sc, ty, &format!("`{name}` is not a type")),
        };
    }
    // The integers: their width, and whether they have two states.
    let integer = [
        ("integer", 32, false),
        ("int", 32, true),
        ("byte", 8, true),
        ("shortint", 16, true),
        ("longint", 64, true),
        ("time", 64, false),
        ("real", 64, true),
        ("realtime", 64, true),
        ("shortreal", 64, true),
        // shortcut: a string is a vector of `STRING` characters, the text at its right and
        // zeros before it, as a text in a `reg`: no methods (`len`, `substr`), and no
        // concatenation of two of them. Give it a length when a testbench needs those.
        ("string", 8 * STRING, false),
    ];
    let integer = integer.into_iter().find(|(word, ..)| has(word));
    let range = match integer {
        Some((_, w, _)) => (w - 1, 0),
        None => dimension(sc, dim)?,
    };
    const KNOWN: [&str; 22] = [
        "wire",
        "reg",
        "logic",
        "integer",
        "int",
        "signed",
        "unsigned",
        "tri",
        "bit",
        "byte",
        "shortint",
        "longint",
        "var",
        "wand",
        "event",
        "time",
        "supply0",
        "supply1",
        "real",
        "realtime",
        "shortreal",
        "string",
    ];
    if let Some(other) = words
        .iter()
        .find(|t| !KNOWN.contains(&t.as_str()) || *t == "wand")
    {
        return unsupported(sc, ty, &format!("the type `{other}`"));
    }
    Ok(Type {
        range,
        signed: integer.is_some_and(|i| i.0 != "time" && i.0 != "string") && !has("unsigned")
            || has("signed"),
        var: integer.is_some()
            || ["reg", "logic", "bit", "var", "event"]
                .iter()
                .any(|w| has(w)),
        // An event is a variable that `->` flips.
        zero: integer.is_some_and(|i| i.2) || has("bit") || has("event") || has("supply0"),
        fields: &[],
        inner,
        real: has("real") || has("realtime") || has("shortreal"),
        text: has("string"),
    })
}

/// The members of an `enum` in a type, as constants: 0, 1... unless they have a value.
fn enums(sc: &mut Scope, ty: Option<&VNode>) -> R<()> {
    let Some(e) = ty.and_then(|t| kid(t, VK::ENUM_TYPE)) else {
        return Ok(());
    };
    let mut next = 0;
    for m in e.children().filter(|c| c.kind() == VK::ENUM_MEMBER) {
        if kid(&m, VK::DIMENSION).is_some() {
            return unsupported(sc, &m, "a range of enum members");
        }
        let name = ident(&m)
            .ok_or(())
            .or_else(|()| verr(sc, &m, "a member without a name"))?;
        if let Some(value) = m.children().filter(|c| c.kind() != VK::NAME).last() {
            next = konst(sc, &value)?;
        }
        sc.syms.insert(name, Sym::Param(next));
        next += 1;
    }
    Ok(())
}

/// `typedef type name;`.
fn typedef(sc: &mut Scope, n: &VNode) -> R<()> {
    let (Some(ty), Some(name)) = (kid(n, VK::DATA_TYPE), ident(n)) else {
        return unsupported(sc, n, "this typedef");
    };
    if kid(n, VK::DIMENSION).is_some() {
        return unsupported(sc, n, "a typedef of an array");
    }
    enums(sc, Some(&ty))?;
    let ty = data_type(sc, Some(&ty))?;
    sc.syms.insert(name, Sym::Type(ty));
    Ok(())
}

/// `import package::name, package::*;`.
fn import(sc: &mut Scope, n: &VNode) -> R<()> {
    for i in n.children().filter(|c| c.kind() == VK::IMPORT_ITEM) {
        let (words, tree) = (toks(&i), sc.tree.clone());
        let [package, _, name] = words.as_slice() else {
            return unsupported(sc, &i, "this import");
        };
        let tree = tree.borrow();
        let Some(declared) = tree.get(&format!("::{package}")) else {
            return verr(
                sc,
                &i,
                &format!("no package `{package}`: compile it before what imports it"),
            );
        };
        match (name.as_str(), declared.get(name)) {
            ("*", _) => sc.syms.extend(declared.clone()),
            (_, Some(sym)) => drop(sc.syms.insert(name.clone(), sym.clone())),
            _ => return verr(sc, &i, &format!("`{package}` does not declare `{name}`")),
        }
    }
    Ok(())
}

/// Elaborates one instance of a module: `params` override its parameters, `conns` are the
/// signals its ports are connected to.
pub(super) fn instance(
    cx: &mut Cx,
    module: &str,
    path: String,
    params: &HashMap<String, i64>,
    conns: &HashMap<String, Sig>,
) -> R<()> {
    let (node, file, lines) = cx
        .vl
        .modules
        .get(module)
        .cloned()
        .ok_or_else(|| format!("no module `{module}`"))?;
    if cx.k.vl_scale.0 == 0 {
        cx.k.vl_scale = (rt::FS_PER_NS, rt::FS_PER_NS);
    }
    let mut sc = Scope {
        syms: HashMap::new(),
        ports: vec![],
        file,
        lines,
        tree: cx.vl.tree.clone(),
        path,
    };
    // `module m import p::*; (...)`, and the imports of the body: a port may need them.
    for i in node.children().filter(|c| c.kind() == VK::PACKAGE_IMPORT) {
        import(&mut sc, &i)?;
    }
    for p in kid(&node, VK::PARAM_PORT_LIST)
        .iter()
        .flat_map(|l| l.children())
        .filter(|c| c.kind() == VK::PARAM_DECL)
    {
        param(&mut sc, &p, params)?;
    }
    // A task or a function may be used before its declaration, and in a parameter.
    for sub in node
        .children()
        .filter(|c| matches!(c.kind(), VK::TASK_DECL | VK::FUNCTION_DECL))
    {
        if let Some(name) = ident(&sub) {
            sc.syms.insert(name, Sym::Sub(sub));
        }
    }
    // The parameters of the body come first too: `input [W-1:0] d;` may need them.
    for p in node.children().filter(|c| c.kind() == VK::PARAM_DECL) {
        param(&mut sc, &p, params)?;
    }
    // `module m (a, b); input a; output reg b;`: the direction of a port in the body, and
    // maybe `reg b;` on its own.
    let in_body = |name: &str, kinds: &[VK]| {
        node.children()
            .filter(|c| kinds.contains(&c.kind()))
            .find(|d| {
                d.children()
                    .any(|c| c.kind() == VK::DECLARATOR && ident(&c).as_deref() == Some(name))
            })
    };
    // A port without a direction or a type has those of the port before it.
    let mut last: Option<VNode> = None;
    for p in kid(&node, VK::PORT_LIST)
        .iter()
        .flat_map(|l| l.children())
        .filter(|c| c.kind() == VK::PORT)
    {
        let name = ident(&p)
            .ok_or(())
            .or_else(|()| verr(&sc, &p, "a port without a name"))?;
        if !toks(&p).is_empty() || kid(&p, VK::DATA_TYPE).is_some() {
            last = Some(p.clone());
        }
        let decl = match last.clone().or_else(|| in_body(&name, &[VK::PORT_DECL])) {
            Some(d)
                if ["input", "output", "inout"]
                    .iter()
                    .any(|dir| has_tok(&d, dir)) =>
            {
                d
            }
            _ => return verr(&sc, &p, &format!("the port `{name}` has no direction")),
        };
        let mut ty = data_type(&sc, kid(&decl, VK::DATA_TYPE).as_ref())?;
        if let Some(more) = in_body(&name, &[VK::NET_DECL, VK::DATA_DECL]) {
            let m = data_type(&sc, kid(&more, VK::DATA_TYPE).as_ref())?;
            ty = Type {
                range: if m.range == (0, 0) { ty.range } else { m.range },
                signed: ty.signed || m.signed,
                var: ty.var || m.var,
                ..ty
            };
        }
        let (range, signed, var) = (ty.range, ty.signed, ty.var);
        let sig = match conns.get(&name).or_else(|| conns.get(&name.to_lowercase())) {
            Some(c) if c.w == ty.width() && c.elems == 0 => {
                if var && has_tok(&decl, "output") {
                    // `output reg`: the wire it is connected to starts as the variable does.
                    // SAFETY: the signal has `w` bytes at `off` of its net.
                    unsafe {
                        std::slice::from_raw_parts_mut(
                            cx.k.nets[c.net as usize].cur.add(c.off as usize),
                            c.w as usize,
                        )
                    }
                    .fill(X);
                }
                // The port is the signal it is connected to, under a name of its own.
                cx.k.add_probe(rt::Probe {
                    name: format!("{}/{name}", sc.path),
                    net: c.net,
                    off: c.off as usize,
                    len: c.w as usize,
                    kind: Kind::Logic,
                    left: range.0,
                    down: range.0 >= range.1,
                    signed,
                });
                Sig {
                    left: range.0,
                    right: range.1,
                    signed,
                    fields: ty.fields,
                    inner: ty.inner,
                    real: ty.real,
                    text: ty.text,
                    ..*c
                }
            }
            // shortcut: no implicit resizing between a port and what it is connected to.
            Some(_) => {
                return verr(
                    &sc,
                    &p,
                    &format!("the port `{name}` and what it is connected to have different widths"),
                );
            }
            None => new_signal(cx, &sc, &name, ty, &[]),
        };
        sc.ports.push(name.clone());
        sc.syms.insert(name, Sym::Sig(sig));
    }
    // Processes last: they may name what the instances below declare (`dut.ready`).
    let process = |i: &VNode| matches!(i.kind(), VK::PROCEDURE | VK::CONTINUOUS_ASSIGN);
    let (processes, others): (Vec<VNode>, Vec<VNode>) = node.children().partition(process);
    for i in others.iter().chain(&processes) {
        item(cx, &mut sc, i, params)?;
    }
    monitors(cx)?;
    sc.tree.borrow_mut().insert(sc.path.clone(), sc.syms);
    Ok(())
}

/// Declares parameters: `given` overrides those that are not local.
fn param(sc: &mut Scope, decl: &VNode, given: &HashMap<String, i64>) -> R<()> {
    let local = has_tok(decl, "localparam");
    for d in decl.children().filter(|c| c.kind() == VK::DECLARATOR) {
        let name = ident(&d)
            .ok_or(())
            .or_else(|()| verr(sc, &d, "a parameter without a name"))?;
        // A parameter set from VHDL comes in lower case.
        let given = given.get(&name).or_else(|| given.get(&name.to_lowercase()));
        // shortcut: a parameter is a 64 bit integer whatever its type; keep its width when a design needs it.
        let value = match (
            given.filter(|_| !local),
            d.children().filter(|c| c.kind() != VK::NAME).last(),
        ) {
            (Some(v), _) => *v,
            (None, Some(default)) => kval(sc, &default)?,
            (None, None) => return verr(sc, &d, &format!("the parameter `{name}` has no value")),
        };
        // `parameter real x = 2;` is a real number.
        let real = kid(decl, VK::DATA_TYPE).is_some_and(|t| has_tok(&t, "real"));
        let value = match real && real_of(value).is_none() && text_of(value).is_none() {
            true => real_id(value as f64),
            false => value,
        };
        sc.syms.insert(name, Sym::Param(value));
    }
    Ok(())
}

/// Elaborates one item of a module or of a generate block.
fn item(cx: &mut Cx, sc: &mut Scope, item: &VNode, params: &HashMap<String, i64>) -> R<()> {
    let none = HashMap::new();
    let k = kids(item);
    match item.kind() {
        VK::NAME
        | VK::PARAM_PORT_LIST
        | VK::PORT_LIST
        | VK::PORT_DECL
        | VK::END_LABEL
        | VK::PACKAGE_IMPORT
        | VK::GENVAR_DECL => {}
        // Applied where the instance is made.
        VK::DEFPARAM_DECL => {
            for a in item.children().filter(|c| c.kind() == VK::ASSIGN_EXPR) {
                if a.children()
                    .next()
                    .map_or(0, |t| t.text().to_string().matches('.').count())
                    != 1
                {
                    return unsupported(
                        sc,
                        &a,
                        "a `defparam` of what is not an instance of this module",
                    );
                }
            }
        }
        VK::INSTANTIATION if gate_of(item).is_some() => {
            implicit(cx, sc, item);
            gate(cx, sc, item)?
        }
        VK::PARAM_DECL => param(sc, item, params)?,
        VK::TYPEDEF_DECL => typedef(sc, item)?,
        VK::TASK_DECL | VK::FUNCTION_DECL => {
            if let Some(name) = ident(item) {
                sc.syms.insert(name, Sym::Sub(item.clone()));
            }
        }
        // shortcut: what a generate block declares is declared in the module (in the iteration,
        // for a loop): no `block.name` from outside.
        VK::GENERATE_REGION | VK::GENERATE_BLOCK => {
            k.iter().try_for_each(|i| self::item(cx, sc, i, &none))?;
            // `label.name` from outside: the names of the module so far, those of the block
            // among them.
            if let Some(label) = kid(item, VK::END_LABEL) {
                let label = label.text().to_string();
                let path = format!("{}/{}", sc.path, label.trim_start_matches(':').trim());
                let seen = sc.syms.clone();
                sc.tree.borrow_mut().entry(path).or_insert(seen);
            }
        }
        VK::GENERATE_IF if k.len() >= 2 => {
            if konst(sc, &k[0])? != 0 {
                self::item(cx, sc, &k[1], &none)?;
            } else if let Some(other) = k.get(2).and_then(|e| e.children().next()) {
                self::item(cx, sc, &other, &none)?;
            }
        }
        VK::GENERATE_FOR if k.len() == 4 => {
            let (init, step) = (kids(&k[0]), kids(&k[2]));
            let (Some(var), 2, 2) = (init.first().and_then(ident), init.len(), step.len()) else {
                return unsupported(sc, item, "this generate loop");
            };
            let label = kid(&k[3], VK::END_LABEL).map_or("genblk".to_string(), |l| {
                l.text()
                    .to_string()
                    .trim_start_matches(':')
                    .trim()
                    .to_string()
            });
            let mut inner = Scope {
                syms: sc.syms.clone(),
                ports: sc.ports.clone(),
                file: sc.file.clone(),
                lines: sc.lines.clone(),
                tree: sc.tree.clone(),
                path: String::new(),
            };
            let mut i = konst(sc, &init[1])?;
            for round in 0.. {
                inner.syms.insert(var.clone(), Sym::Param(i));
                if konst(&inner, &k[1])? == 0 {
                    break;
                }
                if round > 1_000_000 {
                    return verr(sc, item, "this generate loop does not end");
                }
                inner.path = format!("{}/{label}[{i}]", sc.path);
                self::item(cx, &mut inner, &k[3], &none)?;
                // What an iteration declares ends with it, but for `label[i].name`.
                let seen = inner.syms.clone();
                sc.tree.borrow_mut().insert(inner.path.clone(), seen);
                inner.syms = sc.syms.clone();
                inner.syms.insert(var.clone(), Sym::Param(i));
                i = konst(&inner, &step[1])?;
            }
        }
        VK::NET_DECL | VK::DATA_DECL => {
            enums(sc, kid(item, VK::DATA_TYPE).as_ref())?;
            let ty = data_type(sc, kid(item, VK::DATA_TYPE).as_ref())?;
            let var = ty.var;
            for d in item.children().filter(|c| c.kind() == VK::DECLARATOR) {
                let name = ident(&d)
                    .ok_or(())
                    .or_else(|()| verr(sc, &d, "a declaration without a name"))?;
                let array = d
                    .children()
                    .filter(|c| c.kind() == VK::DIMENSION)
                    .map(|dim| dimension(sc, Some(dim)))
                    .collect::<R<Vec<_>>>()?;
                // `output q; reg q;`: the port is already there.
                let sig = match sc.syms.get(&name) {
                    Some(Sym::Sig(port)) if sc.ports.contains(&name) => *port,
                    _ => new_signal(cx, sc, &name, ty, &array),
                };
                if kid(item, VK::DATA_TYPE).is_some_and(|t| has_tok(&t, "supply1")) {
                    // SAFETY: the signal has `w` bytes at `off` of its net.
                    let cur = unsafe { cx.k.nets[sig.net as usize].cur.add(sig.off as usize) };
                    unsafe { std::slice::from_raw_parts_mut(cur, sig.w as usize) }.fill(3);
                }
                sc.syms.insert(name.clone(), Sym::Sig(sig));
                let Some(init) = d
                    .children()
                    .filter(|c| !matches!(c.kind(), VK::NAME | VK::DIMENSION))
                    .last()
                else {
                    continue;
                };
                if var && !sc.file.ends_with(".sv") {
                    // In Verilog, the value is assigned at time 0, an event for every `always`.
                    let bits = match sig.real {
                        true => real_bits(kreal(sc, &init).unwrap_or(konst(sc, &init)? as f64)),
                        false => param_bits(kval(sc, &init)?, sig.w),
                    };
                    late(cx, sc, &format!("init__{name}"), 1, |fx| {
                        let v = fx.vconst(&bits);
                        fx.vset(sig, v);
                        Ok(())
                    })?;
                } else if var {
                    // In SystemVerilog, a variable starts with its value: no event at time 0.
                    let bits = match sig.real {
                        true => real_bits(kreal(sc, &init).unwrap_or(konst(sc, &init)? as f64)),
                        false => param_bits(kval(sc, &init)?, sig.w),
                    };
                    // SAFETY: the signal has `w` bytes at `off` of its net.
                    unsafe {
                        std::slice::from_raw_parts_mut(
                            cx.k.nets[sig.net as usize].cur.add(sig.off as usize),
                            sig.w as usize,
                        )
                    }
                    .copy_from_slice(&bits);
                } else {
                    let target = d
                        .children()
                        .next()
                        .ok_or("internal: declarator without a name")?;
                    continuous(cx, sc, &name, Lhs::Name(&target), &init, None)?;
                }
            }
        }
        VK::CONTINUOUS_ASSIGN => {
            let delay = kid(item, VK::DELAY);
            for a in item.children().filter(|c| c.kind() == VK::ASSIGN_EXPR) {
                let (label, k) = (format!("assign__{}", place(sc, &a).1), kids(&a));
                if k.len() != 2 {
                    return unsupported(sc, &a, "this assignment");
                }
                continuous(cx, sc, &label, Lhs::Node(&k[0]), &k[1], delay.as_ref())?;
            }
        }
        VK::PROCEDURE => {
            let Some(body) = item.children().next() else {
                return Ok(());
            };
            let kind = toks(item)
                .into_iter()
                .find(|t| !t.starts_with("(*"))
                .unwrap_or_default();
            let label = format!("{kind}__{}", place(sc, item).1);
            let sc = &*sc;
            if kind == "initial" {
                return late(cx, sc, &label, 2, |fx| fx.vstmt(sc, &body));
            }
            let saved = std::mem::replace(&mut cx.path, sc.path.clone());
            let done = process(cx, &label, |fx, start| {
                match kind.as_str() {
                    "always" | "always_ff" | "always_comb" | "always_latch" => {
                        fx.jump_to_new(start);
                        fx.vstmt(sc, &body)?;
                        if matches!(kind.as_str(), "always_comb" | "always_latch") {
                            let reads = std::mem::take(&mut fx.reads);
                            fx.wait(Some(reads), None, V::K(-1))?;
                        } else if fx.resumes.is_empty() {
                            return verr(
                                sc,
                                item,
                                "an `always` without a delay or an event control never suspends",
                            );
                        }
                    }
                    _ => return unsupported(sc, item, &format!("`{kind}`")),
                }
                Ok(())
            });
            cx.path = saved;
            done?;
        }
        VK::INSTANTIATION => {
            // What is declared so far, for the instance to name it from below.
            implicit(cx, sc, item);
            let seen = sc.syms.clone();
            sc.tree.borrow_mut().insert(sc.path.clone(), seen);
            instantiate(cx, sc, item)?
        }
        other => return unsupported(sc, item, &format!("this module item ({other:?})")),
    }
    Ok(())
}

/// A process that runs `body` once, after the processes of a lower rank have started.
fn late(
    cx: &mut Cx,
    sc: &Scope,
    label: &str,
    rank: u8,
    body: impl FnOnce(&mut Fx) -> R<()>,
) -> R<()> {
    let saved = std::mem::replace(&mut cx.path, sc.path.clone());
    cx.k.late.insert(cx.k.procs.len() as u32, rank);
    let done = process(cx, label, |fx, start| {
        body(fx)?;
        fx.wait(Some(vec![]), None, V::K(-1))?;
        fx.jump_to_new(start);
        Ok(())
    });
    cx.path = saved;
    done
}

enum Lhs<'n> {
    Name(&'n VNode),
    Node(&'n VNode),
}

/// A continuous assignment: a process that assigns again when what it reads changes.
fn continuous(
    cx: &mut Cx,
    sc: &Scope,
    label: &str,
    lhs: Lhs,
    rhs: &VNode,
    delay: Option<&VNode>,
) -> R<()> {
    let saved = std::mem::replace(&mut cx.path, sc.path.clone());
    let done = process(cx, label, |fx, start| {
        fx.jump_to_new(start);
        match lhs {
            // The name of a declaration is the whole signal.
            Lhs::Name(name) => {
                let s = signal(sc, name)?;
                let (rw, rs) = width(sc, rhs)?;
                let m = s.w.max(rw);
                let v = fx.vev(sc, rhs, m, rs)?;
                let v = fx.vresize(v, m, s.w, false);
                let k = &mut fx.cx.k;
                let drv = *fx.drv.entry(s.net).or_insert_with(|| k.add_driver(s.net));
                k.drive(drv, s.off as usize, (s.off + s.w) as usize);
                fx.call(
                    rt::rt_vl_set as *const () as usize,
                    &[V::K(drv as i64), V::K(s.off as i64), v, V::K(s.w as i64)],
                );
            }
            Lhs::Node(lhs) => {
                fx.cx.vl.after = delay.map(|d| fx.vdelay_fs(sc, d)).transpose()?;
                let done = fx.vassign(sc, lhs, rhs, 2);
                fx.cx.vl.after = None;
                done?
            }
        }
        let reads = std::mem::take(&mut fx.reads);
        fx.wait(Some(reads), None, V::K(-1))
    });
    cx.k.procs.last_mut().unwrap().first = true;
    cx.path = saved;
    done
}

/// A name that is not declared, connected to a port of an instance, is a wire of one bit.
fn implicit(cx: &mut Cx, sc: &mut Scope, n: &VNode) {
    let pins = n
        .children()
        .filter(|c| c.kind() == VK::INSTANCE)
        .flat_map(|i| {
            i.children()
                .filter(|c| c.kind() == VK::CONNECTION)
                .collect::<Vec<_>>()
        })
        .flat_map(|c| {
            c.children()
                .filter(|p| p.kind() == VK::NAME_REF)
                .collect::<Vec<_>>()
        });
    for pin in pins {
        let name = pin.text().to_string().trim().to_string();
        let plain = name.chars().all(|c| c.is_alphanumeric() || c == '_');
        if plain && find(sc, &name).is_none() {
            let wire = new_signal(cx, sc, &name, Type::bits(1, false), &[]);
            sc.syms.insert(name, Sym::Sig(wire));
        }
    }
}

const GATES: [&str; 8] = ["and", "or", "xor", "nand", "nor", "xnor", "buf", "not"];

/// Which gate an instantiation is of, if any.
fn gate_of(n: &VNode) -> Option<usize> {
    GATES
        .iter()
        .position(|g| toks(n).first().is_some_and(|t| t == g))
}

/// `and g (out, a, b);`, `not (out1, out2, a);`: a continuous assignment to each output.
fn gate(cx: &mut Cx, sc: &Scope, n: &VNode) -> R<()> {
    let op = gate_of(n).ok_or("internal: not a gate")?;
    let delay = kid(n, VK::DELAY);
    for inst in n.children().filter(|c| c.kind() == VK::INSTANCE) {
        let pins: Vec<VNode> = inst
            .children()
            .filter(|c| c.kind() == VK::CONNECTION)
            .filter_map(|c| c.children().next())
            .collect();
        if pins.len() < 2 {
            return verr(sc, &inst, "a gate needs an output and an input");
        }
        // `buf` and `not` have one input, the last, and the others have one output, the first.
        let (outs, ins) = pins.split_at(if op >= 6 { pins.len() - 1 } else { 1 });
        for (i, out) in outs.iter().enumerate() {
            let label = format!("gate__{}_{i}", place(sc, &inst).1);
            let saved = std::mem::replace(&mut cx.path, sc.path.clone());
            let done = process(cx, &label, |fx, start| {
                fx.jump_to_new(start);
                let all = fx.temp(ins.len() as u32);
                for (i, pin) in ins.iter().enumerate() {
                    let v = fx.vev(sc, pin, 1, false)?;
                    let at = fx.ibin(Op::Add, all, V::K(i as i64));
                    fx.call(rt::rt_copy as *const () as usize, &[at, v, V::K(1)]);
                }
                // As a reduction of the inputs: `buf` is `|` of one bit and `not` is `~|`.
                let (dst, code) = (fx.temp(1), [0, 1, 2, 3, 4, 5, 1, 4][op]);
                fx.call(
                    rt::rt_vl_reduce as *const () as usize,
                    &[V::K(code), dst, V::K(1), all, V::K(ins.len() as i64)],
                );
                fx.cx.vl.after = delay.as_ref().map(|d| fx.vdelay_fs(sc, d)).transpose()?;
                let done = fx.vstore(sc, out, dst, 2);
                fx.cx.vl.after = None;
                done?;
                let reads = std::mem::take(&mut fx.reads);
                fx.wait(Some(reads), None, V::K(-1))
            });
            cx.k.procs.last_mut().unwrap().first = true;
            cx.path = saved;
            done?;
        }
    }
    Ok(())
}

/// The processes of the `$monitor` calls met so far: each prints at the end of a time step
/// in which what it prints changed.
// shortcut: every `$monitor` goes on, where the standard has the last one replace the others;
// stop the earlier ones, and add `$monitoroff`, when a testbench needs it.
fn monitors(cx: &mut Cx) -> R<()> {
    // A branch of a `fork` may have a `fork` of its own.
    // shortcut: a branch that is started again while it runs goes on, where it should run
    // twice; make processes at run time when a testbench forks in a loop without `join`.
    while let Some((sc, stmt, go, done)) = cx.vl.forks.pop() {
        let saved = std::mem::replace(&mut cx.path, sc.path.clone());
        let made = process(
            cx,
            &format!("fork__{}", place(&sc, &stmt).1),
            |fx, start| {
                fx.jump_to_new(start);
                let cur = fx.cx.k.nets[go.net as usize].cur as i64 + go.off as i64;
                let c = fx.call(rt::rt_vl_true as *const () as usize, &[V::K(cur), V::K(1)]);
                let (run, wait) = (fx.b.create_block(), fx.b.create_block());
                fx.branch(c, run, wait);
                fx.b.switch_to_block(wait);
                fx.wait(Some(vec![(go.net, go.off, 1)]), None, V::K(-1))?;
                fx.b.ins().jump(start, &[]);
                fx.b.switch_to_block(run);
                let (zero, one) = (fx.vconst(&[2]), fx.vconst(&[3]));
                fx.vset(go, zero);
                fx.vstmt(&sc, &stmt)?;
                fx.vset(done, one);
                Ok(())
            },
        );
        cx.path = saved;
        made?;
    }
    for (sc, n, args, flag) in std::mem::take(&mut cx.vl.monitors) {
        let saved = std::mem::replace(&mut cx.path, sc.path.clone());
        let done = process(
            cx,
            &format!("monitor__{}", place(&sc, &n).1),
            |fx, start| {
                fx.wait(Some(vec![(flag.net, flag.off, 1)]), None, V::K(-1))?;
                fx.jump_to_new(start);
                fx.call(rt::rt_postpone as *const () as usize, &[]);
                fx.wait(Some(vec![]), None, V::K(-1))?;
                let mark = fx.reads.len();
                fx.vdisplay(&sc, &n, &args, None)?;
                let reads = fx.reads.split_off(mark);
                fx.wait(Some(reads), None, V::K(-1))
            },
        );
        cx.path = saved;
        done?;
    }
    Ok(())
}

/// An instantiation: `mod #(.P(v)) name (.port(signal), ...);`.
fn instantiate(cx: &mut Cx, sc: &Scope, n: &VNode) -> R<()> {
    let module = n
        .children()
        .next()
        .and_then(|c| ident(&c))
        .ok_or(())
        .or_else(|()| verr(sc, n, "an instantiation without a module name"))?;
    // A module, or else an entity of VHDL: its name in lower case there.
    let entity = match cx.vl.modules.contains_key(&module) {
        true => None,
        false => match cx.find_entity(&module.to_lowercase()) {
            Some(entity) => Some(entity),
            None => return verr(sc, n, &format!("no module or entity `{module}`")),
        },
    };
    // The parameters and the ports of the module, in order, for what is given by position.
    // shortcut: an entity takes them by name only; read its interface for their order when needed.
    let decl = cx.vl.modules.get(&module).map(|m| m.0.clone());
    let decl = decl.unwrap_or_else(|| n.clone());
    let names = |n: &VNode| {
        n.children()
            .filter(|c| matches!(c.kind(), VK::DECLARATOR | VK::PORT))
            .filter_map(|d| ident(&d))
            .collect::<Vec<_>>()
    };
    let param_order: Vec<String> = kid(&decl, VK::PARAM_PORT_LIST)
        .iter()
        .flat_map(|l| l.children())
        .chain(decl.children())
        .filter(|c| c.kind() == VK::PARAM_DECL && !has_tok(c, "localparam"))
        .flat_map(|p| names(&p))
        .collect();
    let port_order = kid(&decl, VK::PORT_LIST)
        .map(|l| names(&l))
        .unwrap_or_default();
    let named = |list: &VNode, order: &[String]| -> R<Vec<(String, Option<VNode>)>> {
        let mut out = vec![];
        for (i, c) in list
            .children()
            .filter(|c| c.kind() == VK::CONNECTION)
            .enumerate()
        {
            if has_tok(&c, ".*") {
                // Below, once the ports given by name are known.
            } else if has_tok(&c, ".") {
                let name = ident(&c)
                    .ok_or(())
                    .or_else(|()| verr(sc, &c, "a connection without a name"))?;
                // `.name` alone is `.name(name)`.
                let skip = if has_tok(&c, "(") {
                    VK::NAME
                } else {
                    VK::ERROR
                };
                out.push((name, c.children().filter(|k| k.kind() != skip).last()));
            } else if let Some(name) = order.get(i) {
                out.push((name.clone(), c.children().next()));
            } else {
                return verr(
                    sc,
                    &c,
                    &format!("`{module}` has only {} of these", order.len()),
                );
            }
        }
        Ok(out)
    };
    let mut params = HashMap::new();
    for (name, value) in kid(n, VK::PARAM_VALUES)
        .map(|p| named(&p, &param_order))
        .transpose()?
        .unwrap_or_default()
    {
        if let Some(v) = value {
            params.insert(name, kval(sc, &v)?);
        }
    }
    for inst in n.children().filter(|c| c.kind() == VK::INSTANCE) {
        let name = ident(&inst)
            .ok_or(())
            .or_else(|()| verr(sc, &inst, "an instance without a name"))?;
        // `defparam name.P = value;`, anywhere in the module.
        let mut params = params.clone();
        for a in n
            .ancestors()
            .flat_map(|up| {
                up.children()
                    .filter(|c| c.kind() == VK::DEFPARAM_DECL)
                    .collect::<Vec<_>>()
            })
            .flat_map(|d| {
                d.children()
                    .filter(|c| c.kind() == VK::ASSIGN_EXPR)
                    .collect::<Vec<_>>()
            })
        {
            let k = kids(&a);
            let target: String = k[0].text().to_string().split_whitespace().collect();
            if let (Some(p), 2) = (target.strip_prefix(&format!("{name}.")), k.len()) {
                params.insert(p.to_string(), kval(sc, &k[1])?);
            }
        }
        let mut conns = HashMap::new();
        for (port, actual) in named(&inst, &port_order)? {
            let Some(actual) = actual else { continue };
            // A signal, or a part of one known now, is the port itself; anything else is
            // computed into a net of its own.
            let direct = match shape(sc, &actual) {
                Ok((s, w)) if s.elems == 0 => {
                    match scratch(cx, |fx| Ok((fx.vsel(sc, &actual)?.pos, false))) {
                        Ok(V::K(pos)) => Some(Sig {
                            off: pos as u32,
                            w,
                            left: w as i64 - 1,
                            right: 0,
                            ..s
                        }),
                        _ => None,
                    }
                }
                _ => None,
            };
            let sig = match direct {
                Some(sig) => sig,
                None => {
                    let (w, signed) = width(sc, &actual)?;
                    let label = format!("{name}.{port}");
                    let sig = new_signal(cx, sc, &label, Type::bits(w, signed), &[]);
                    let saved = std::mem::replace(&mut cx.path, sc.path.clone());
                    let done = process(cx, &label, |fx, start| {
                        fx.jump_to_new(start);
                        let v = fx.vev(sc, &actual, w, signed)?;
                        let k = &mut fx.cx.k;
                        let drv = *fx
                            .drv
                            .entry(sig.net)
                            .or_insert_with(|| k.add_driver(sig.net));
                        k.drive(drv, 0, w as usize);
                        fx.call(
                            rt::rt_vl_set as *const () as usize,
                            &[V::K(drv as i64), V::K(0), v, V::K(w as i64)],
                        );
                        let reads = std::mem::take(&mut fx.reads);
                        fx.wait(Some(reads), None, V::K(-1))
                    });
                    cx.k.procs.last_mut().unwrap().first = true;
                    cx.path = saved;
                    done?;
                    sig
                }
            };
            conns.insert(port, sig);
        }
        // `.*`: every other port is connected to the signal of its name, when there is one.
        if inst.children().any(|c| has_tok(&c, ".*")) {
            for port in &port_order {
                if let (false, Some(Sym::Sig(s))) = (conns.contains_key(port), sc.syms.get(port)) {
                    conns.insert(port.clone(), *s);
                }
            }
        }
        let path = format!("{}/{name}", sc.path);
        let Some(entity) = entity else {
            instance(cx, &module, path, &params, &conns)?;
            continue;
        };
        let arch = cx.find_arch(entity, None)?;
        let integer = |(name, v): (&String, &i64)| (name.to_lowercase(), Obj::Const(*v, WORD));
        let wire = |(name, s): (&String, &Sig)| (name.to_lowercase(), (s.net, s.off, s.w));
        let (generics, wires) = (
            params.iter().map(integer).collect(),
            conns.iter().map(wire).collect(),
        );
        super::instance(cx, entity, arch, path, generics, HashMap::new(), wires).map_err(|e| {
            format!(
                "{e}\n  instantiated at {}({})",
                place(sc, &inst).0,
                place(sc, &inst).1
            )
        })?;
    }
    Ok(())
}
