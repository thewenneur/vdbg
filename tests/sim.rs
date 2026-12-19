//! Runs the command-line tools on the test designs and compares the
//! transcripts with the stored ones, which were checked against GHDL 4.1
//! (same messages at the same simulation times).
//! Set `VDBG_BLESS=1` to rewrite them.

use std::path::{Path, PathBuf};
use std::process::Command;

fn run(dir: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_vdbg"))
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "vdbg {args:?} failed:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn check(name: &str, top: &str) -> std::path::PathBuf {
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let dir = std::env::temp_dir().join(format!("vdbg-test-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    run(&dir, &["vlib", "work"]);
    run(
        &dir,
        &[
            "vcom",
            "-2008",
            tests.join(format!("{name}.vhd")).to_str().unwrap(),
        ],
    );
    let out = run(
        &dir,
        &["vsim", "-c", "-do", "vcd file out.vcd; run -all; quit", top],
    );
    let out = out.replace(tests.to_str().unwrap(), "<tests>");
    let golden = tests.join(format!("{name}.transcript"));
    if std::env::var_os("VDBG_BLESS").is_some() {
        std::fs::write(&golden, &out).unwrap();
    }
    assert_eq!(
        out,
        std::fs::read_to_string(&golden).unwrap_or_default(),
        "transcript of {name} changed"
    );
    dir
}

#[test]
fn counter() {
    let dir = check("counter", "counter_tb");
    let vcd = std::fs::read_to_string(dir.join("out.vcd")).unwrap();
    // The port `count` of the instance and the signal it is connected to are one net.
    assert_eq!(vcd.matches(" count [3:0] $end").count(), 2, "{vcd}");
    // The counter wrapped to 4 at the 20th rising edge, 215 ns.
    assert!(
        vcd.contains("#215000000\n1p0\n") && vcd.contains("b0100 p3\nb0100 p8\n#216"),
        "{vcd}"
    );
}

#[test]
fn features() {
    check("features", "features_tb");
}

#[test]
fn subprograms() {
    check("subprograms", "subprograms_tb");
}

/// Slices that move with a loop variable, constants of a function that size its variables:
/// the same messages as GHDL 4.1.
#[test]
fn static_sizes() {
    check("sizes", "sizes");
}

/// Sizes that the running code computes (slices by variables, `to_unsigned(x, n)`, strings
/// cut and returned, returns of different lengths): the same messages as GHDL 4.1.
#[test]
fn run_time_sizes() {
    check("dynamic", "dynamic");
}

/// Subprograms that call themselves, where elaboration can tell the depth (a vector halved
/// at each level, a constant counted down): the same messages as GHDL 4.1.
#[test]
fn recursion() {
    check("recursion", "recursion");
}

/// Subprograms that call themselves as deep as the running code decides (two calls per
/// level, a vector result, an `inout`, two functions calling each other, the same function
/// from two processes): the same messages as GHDL 4.1.
#[test]
fn run_time_recursion() {
    check("deep", "deep");
}

/// 300 instances that each drive one element of the same array signal: the same messages
/// as GHDL 4.1. Each driver holds its own element only, and the run is linear in the count.
#[test]
fn many_drivers() {
    check("many", "many");
}

#[test]
fn records() {
    check("records", "records");
}

#[test]
fn mixed() {
    check("mixed", "mixed_tb");
}

#[test]
fn textio() {
    let dir = check("textio", "textio_tb");
    // The file the testbench wrote, then appended to.
    let text = std::fs::read_to_string(dir.join("textio_tmp.txt")).unwrap();
    assert_eq!(
        text,
        "BEEF\n00ff\n12 abc true 1 0101 rest\ncount=42    7|ab  |Ztrue10 nsC0DE\n"
    );
}

#[test]
fn clean_up() {
    let dir = std::env::temp_dir().join(format!("vdbg-test-clean-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("other")).unwrap();
    std::fs::write(dir.join("other/keep.txt"), "mine").unwrap();
    std::fs::write(
        dir.join("modelsim.ini"),
        "[Library]\nold = x\n[vsim]\nResolution = ns\n",
    )
    .unwrap();
    let counter = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/counter.vhd");
    run(&dir, &["vmap", "other", "other"]);
    run(&dir, &["vcom", counter.to_str().unwrap()]);
    run(&dir, &["vcom", "-work", "other", counter.to_str().unwrap()]);
    // vmap keeps what it does not own in modelsim.ini.
    let ini = std::fs::read_to_string(dir.join("modelsim.ini")).unwrap();
    assert_eq!(
        ini,
        "[Library]\nother = other\nold = x\n[vsim]\nResolution = ns\n"
    );
    assert_eq!(
        run(&dir, &["vdir", "-lib", "other"]).trim(),
        "Library other\nARCHITECTURE rtl of counter\nARCHITECTURE sim of counter_tb\nENTITY counter\nENTITY counter_tb"
    );
    run(&dir, &["vdel", "-all"]);
    assert!(!dir.join("work").exists());
    run(&dir, &["clean"]);
    // A directory with someone else's files loses only vdbg's file.
    let left: Vec<_> = std::fs::read_dir(dir.join("other"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(left, ["keep.txt"]);
}

#[test]
fn project() {
    // No vlib or vcom: `run` finds the sources below the current directory.
    let dir = std::env::temp_dir().join(format!("vdbg-test-project-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("rtl")).unwrap();
    std::fs::write(dir.join("vfl.toml"), "").unwrap();
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/counter.vhd"),
        dir.join("rtl/counter.vhd"),
    )
    .unwrap();
    let out = run(&dir, &["run", "counter_tb"]);
    let golden = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/counter.transcript"),
    )
    .unwrap();
    // The same messages as with vlib, vcom and vsim.
    let messages = |t: &str| {
        t.lines()
            .filter(|l| l.starts_with("# ** "))
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    assert!(
        !messages(&golden).is_empty() && messages(&out) == messages(&golden),
        "{out}"
    );
    assert!(!dir.join("work").exists());
    let missing = Command::new(env!("CARGO_BIN_EXE_vdbg"))
        .args(["run", "nothing"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("no entity or configuration `nothing`")
    );
}

/// `run` takes a vendor library the project lacks from the Quartus installation, and says
/// what to do when it finds none.
#[test]
fn project_vendor_library() {
    let dir = std::env::temp_dir().join(format!("vdbg-test-vendor-{}", std::process::id()));
    let sim_lib = dir.join("quartus/eda/sim_lib");
    std::fs::create_dir_all(dir.join("design")).unwrap();
    std::fs::create_dir_all(&sim_lib).unwrap();
    let files = [
        ("design/vfl.toml", ""),
        (
            "design/tb.vhd",
            "library altera_mf;\nuse altera_mf.altera_mf_components.all;\nentity tb is end;\n\
             architecture a of tb is\n  signal q : integer;\nbegin\n  \
             u : altsyncram port map (q => q);\n  \
             process begin wait for 1 ns; report \"q=\" & integer'image(q); wait; end process;\nend;\n",
        ),
        (
            "quartus/eda/sim_lib/altera_mf_components.vhd",
            "package altera_mf_components is\n  \
             component altsyncram port (q : out integer); end component;\nend;\n",
        ),
        (
            "quartus/eda/sim_lib/altera_mf.vhd",
            "entity altsyncram is port (q : out integer := 42); end;\n\
             architecture a of altsyncram is begin end;\n",
        ),
    ];
    for (name, text) in files {
        std::fs::write(dir.join(name), text).unwrap();
    }
    let vdbg = |root: &Path| {
        Command::new(env!("CARGO_BIN_EXE_vdbg"))
            .args(["run", "tb"])
            .current_dir(dir.join("design"))
            .env("QUARTUS_ROOTDIR", root)
            .env("QUARTUS_ROOTDIR_OVERRIDE", root)
            .output()
            .unwrap()
    };
    // The `quartus` folder, the installation folder, `quartus/bin64`, and a quoted value.
    std::fs::create_dir_all(dir.join("quartus/bin64")).unwrap();
    for root in [
        dir.join("quartus"),
        dir.clone(),
        dir.join("quartus/bin64"),
        PathBuf::from(format!("\"{}\"", dir.join("quartus").display())),
    ] {
        let out = vdbg(&root);
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("q=42"),
            "{}: {out:?}",
            root.display()
        );
    }
    let out = vdbg(&dir.join("nothing"));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("library `altera_mf` is used but no file")
            && err.matches("nothing: no `eda/sim_lib` folder").count() == 1
            && !err.contains("*/"),
        "{err}"
    );
    // A sim_lib without the files says which are missing.
    std::fs::remove_file(sim_lib.join("altera_mf.vhd")).unwrap();
    let err = String::from_utf8_lossy(&vdbg(&dir.join("quartus")).stderr).to_string();
    assert!(err.contains("sim_lib: no altera_mf.vhd"), "{err}");
}

/// `run` parses a Verilog file as vfl does: the include directories and macros of a tool file
/// that lists it, and the `define_files` of `vfl.toml`.
#[test]
fn project_verilog_settings() {
    let dir = std::env::temp_dir().join(format!("vdbg-test-project-v-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("inc")).unwrap();
    let files = [
        ("vfl.toml", "[verilog]\ndefine_files = [\"defs.vh\"]\n"),
        ("sim.f", "+incdir+inc\n+define+FROM_LIST=5\ntop.v\n"),
        ("inc/w.vh", "`define WIDTH 3\n"),
        ("defs.vh", "`define GREETING 42\n"),
        (
            "top.v",
            "`include \"w.vh\"\nmodule top;\n  initial begin\n    \
             $display(\"w=%0d list=%0d g=%0d\", `WIDTH, `FROM_LIST, `GREETING);\n    \
             $finish;\n  end\nendmodule\n",
        ),
    ];
    for (name, text) in files {
        std::fs::write(dir.join(name), text).unwrap();
    }
    let out = run(&dir, &["run", "top"]);
    assert!(out.contains("w=3 list=5 g=42"), "{out}");
}

/// Runs `top` after `vlog` of `tests/<name>.v` (and `vcom` of `tests/<name>.vhd` if `vhdl`),
/// and compares with the stored transcript.
fn check_verilog(name: &str, top: &str, vhdl: bool) {
    check_verilog_with(name, top, vhdl, &[], &[], &[]);
}

/// As `check_verilog`, with options for `vlog` and `vsim`, and `data` files of `tests` that the
/// simulation reads from its directory.
fn check_verilog_with(
    name: &str,
    top: &str,
    vhdl: bool,
    vlog: &[&str],
    vsim: &[&str],
    data: &[&str],
) {
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let dir = std::env::temp_dir().join(format!("vdbg-test-{name}-{top}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for file in data {
        std::fs::copy(tests.join(file), dir.join(file)).unwrap();
    }
    let mut source = tests.join(format!("{name}.v"));
    if !source.exists() {
        source.set_extension("sv");
    }
    let mut args = vec!["vlog"];
    args.extend(vlog);
    args.push(source.to_str().unwrap());
    run(&dir, &args);
    if vhdl {
        run(
            &dir,
            &["vcom", tests.join(format!("{name}.vhd")).to_str().unwrap()],
        );
    }
    let mut args = vec!["vsim", "-c", "-do", "run -all; quit", top];
    args.extend(vsim);
    let out = run(&dir, &args).replace(tests.to_str().unwrap(), "<tests>");
    let golden = tests.join(format!("{name}.{top}.transcript"));
    if std::env::var_os("VDBG_BLESS").is_some() {
        std::fs::write(&golden, &out).unwrap();
    }
    assert_eq!(
        out,
        std::fs::read_to_string(&golden).unwrap_or_default(),
        "transcript of {top} changed"
    );
}

/// The Tcl of `.do` scripts: the same lines as tclsh 8.6 prints for these scripts.
#[test]
fn tcl_language() {
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    for name in ["tcl_basic", "tcl_more", "tcl_files"] {
        let script = tests.join(format!("{name}.tcl"));
        // `quietly`: tclsh does not show what each command returns.
        let script = format!("quietly source {}", script.display());
        let out = run(&tests, &["vsim", "-c", "-do", &script]);
        let printed: Vec<&str> = (out.lines().skip(1))
            .map(|l| l.strip_prefix("# ").unwrap_or(l.trim_start_matches('#')))
            .collect();
        let expected = std::fs::read_to_string(tests.join(format!("{name}.out"))).unwrap();
        assert_eq!(printed, expected.lines().collect::<Vec<_>>(), "{name}");
    }
}

/// A script that compiles, loads and runs, as scripts written for ModelSim do; `onerror`,
/// `do` with arguments, a command that is not there yet, `quit -sim` and `quit -code`.
#[test]
fn do_script() {
    transcript("do_script", 3); // the last `onerror` ends the script
}

/// `examine`, `force` (clock by `-repeat`, `-deposit`, `-cancel`), `noforce` and `$now` on the
/// counter with no testbench.
#[test]
fn force_examine() {
    transcript("force", 0);
}

/// `when` on a value, on an event and with `or`, `nowhen`, and `stop` from a `when`.
#[test]
fn when_stop() {
    transcript("when", 0);
}

/// `bp`, `bd`, `step`, `run -continue`, and leaving a design at a breakpoint.
#[test]
fn breakpoints() {
    transcript("break", 0);
}

/// `step -over` in VHDL (expanded and recursive subprograms) and in Verilog (a task).
#[test]
fn step_over() {
    transcript("over", 0);
}

/// `-g` values of every type, and the constructs open-logic's base library needed.
#[test]
fn generics() {
    transcript("generics", 1);
}

/// Strings of run-time length as values, and the rest of what open-logic's other areas needed.
#[test]
fn texts() {
    transcript("texts", 0);
}

/// The operators of VHDL on vectors of every kind and size: the messages of GHDL 4.1.
#[test]
fn operators() {
    transcript("operators", 0);
}

/// Arithmetic on 140 to 400 bits in Verilog: the same `$display` lines as Icarus Verilog 12.
#[test]
fn verilog_wide() {
    check_verilog("verilog_wide", "widev", false);
}

/// Variables, parameters, the call stack and memories at a break.
#[test]
fn locals() {
    transcript("locals", 1);
}

/// Deferred constants, aliases, standard functions and attributes.
#[test]
fn attributes() {
    transcript("attributes", 0);
}

/// `mem load` and `mem save` in each format, on a VHDL and on a Verilog memory.
#[test]
fn memory_files() {
    transcript("memfile", 1);
}

/// Arrays of several dimensions and operators declared by the design.
#[test]
fn dimensions() {
    transcript("dimensions", 0);
}

/// Protected types, shared variables and access types.
#[test]
fn protected() {
    transcript("protected", 0);
}

/// A unit compiled again from another file replaces the first one.
#[test]
fn recompile() {
    transcript("recompile", 0);
}

/// A unit that the top does not use and that is out of date does not stop the load.
#[test]
fn stale_unit() {
    transcript("stale", 0);
}

/// `-g` and `-G` on generics below the top.
#[test]
fn given() {
    transcript("given", 0);
}

/// A failure during elaboration stops the load.
#[test]
fn failure_load() {
    transcript("failure_load", 1);
}

/// Configuration units and specifications.
#[test]
fn configurations() {
    transcript("configurations", 0);
}

/// Blocks with generics, ports and guards.
#[test]
fn blocks() {
    transcript("blocks", 0);
}

/// `'stable` and `'quiet` as signals.
#[test]
fn stable() {
    transcript("stable", 0);
}

/// The packages that read vectors as numbers, besides numeric_std.
#[test]
fn ieee_packages() {
    transcript("ieee_packages", 0);
}

/// math_complex, from the body of IEEE.
#[test]
fn math_complex() {
    transcript("math_complex", 0);
}

/// Packages with generics, and their instances.
#[test]
fn generic_packages() {
    transcript("generic_packages", 0);
}

/// fixed_pkg and float_pkg, from the bodies of IEEE.
#[test]
fn fixed_float() {
    transcript("fixed_float", 0);
}

/// A `line` is a pointer to a string; text of the fixed and float packages.
#[test]
fn lines() {
    transcript("lines", 0);
}

/// Generics of a package that are types and subprograms.
#[test]
fn package_generics() {
    transcript("package_generics", 0);
}

/// What OSVVM writes: a procedure named as one of textio, `tee`, `justify`, a file of a
/// package, an alias of a procedure, a literal that two types have, recursion with a
/// longer text at each level, a protected object built by its own methods, and one
/// declared in a method of another.
#[test]
fn osvvm_ways() {
    let dir = transcript("osvvm_ways", 0);
    let log = std::fs::read_to_string(dir.join("ways_log.txt")).unwrap();
    assert_eq!(log, "to the file and the transcript\n");
}

/// Resolution functions of the design with one driver or several, alone and as elements
/// of a record through a port; aggregate targets, functions told apart by their result,
/// an alias with a signature, local arrays of records of a computed length, paths of units.
#[test]
fn resolution() {
    transcript("resolution", 0);
}

/// Subprogram generics called on what an access value points to; a procedure and a
/// function of the same profile.
#[test]
fn scoreboard() {
    transcript("scoreboard", 0);
}

/// `to_string` as a value, initial values of a computed length, `(x'range => v)` actuals.
#[test]
fn text_values() {
    transcript("text_values", 0);
}

#[test]
fn vc_ways() {
    transcript("vc_ways", 0);
}

#[test]
fn record_nests() {
    transcript("record_nests", 0);
}

/// What a port drives starts from the default value of the port.
#[test]
fn port_starts() {
    transcript("port_starts", 0);
}

/// Declarations and statements of an entity, per instance; text parameters handed on.
#[test]
fn entity_parts() {
    transcript("entity_parts", 0);
}

/// Units of the same name in two libraries.
#[test]
fn lib_names() {
    transcript("lib_names", 0);
}

/// Two instances of a generic package in one design: signals, and calls told apart by
/// the type of an object.
#[test]
fn instance_ways() {
    transcript("instance_ways", 0);
}

/// Files that are not text, reals and times read from a line.
#[test]
fn raw_files() {
    transcript("raw_files", 0);
}

/// A physical type of the design, as GHDL 4.1 computes it.
#[test]
fn physical_types() {
    transcript("physical_types", 0);
}

/// Attributes of the design, and the bounds of values of open array types: the same lines
/// as GHDL 4.1.
#[test]
fn user_attributes() {
    transcript("user_attributes", 0);
}

/// Loops over enumerations, arrays of integers in order, a component left unbound: the
/// same lines as GHDL 4.1.
#[test]
fn enum_loops() {
    transcript("enum_loops", 0);
}

/// Forms of types, literals and targets from the conformance suite: the same lines as
/// GHDL 4.1.
#[test]
fn type_forms() {
    transcript("type_forms", 0);
}

/// Guarded signals, `null` transactions and disconnection specifications: the same lines
/// as GHDL 4.1.
#[test]
fn guarded_signals() {
    transcript("guarded_signals", 0);
}

/// Conversions on the formal of a port map.
#[test]
fn formal_conversions() {
    transcript("formal_conversions", 0);
}

/// `examine` of arrays of scalars and of records; two sources for a signal that is not
/// resolved stop the load.
#[test]
fn unresolved_sources() {
    transcript("unresolved_sources", 2);
}

/// A value outside of the range of its integer subtype stops the simulation.
#[test]
fn range_checks() {
    transcript("range_checks", 3);
}

/// Names expanded with an entity, an architecture, a block, a process, a loop or a
/// subprogram, and conversions on the formals of a call: the same values as GHDL 4.1.
#[test]
fn expanded_names() {
    transcript("expanded_names", 0);
}

/// Forms met in the VHDL-93 conformance suite: an indexed call without arguments,
/// enumeration indexes of a second dimension and of aggregate choices, `'base`, an
/// access subtype with a constraint, named targets, `f.field`: the values of GHDL 4.1.
#[test]
fn name_forms() {
    transcript("name_forms", 0);
}

/// A component instance without a port map under a configuration specification whose
/// maps name the generics and ports of the component: they stand at their defaults.
#[test]
fn binding_open_ports() {
    transcript("binding_open_ports", 0);
}

/// What the language does not allow is refused by `vcom`: a constant or a wrong kind
/// of object as a target, a missing body, a value returned by a procedure, a `case`
/// that leaves a value out.
#[test]
fn illegal() {
    transcript("illegal", 1);
}

/// A label used as a value: the message says what it is, not that it is unsupported.
#[test]
fn no_value() {
    transcript("no_value", 1);
}

/// Values out of range that elaboration knows: a subtype range outside its type mark,
/// a constant out of its subtype.
#[test]
fn static_ranges() {
    transcript("static_ranges", 0);
}

/// An array generic given element by element: `generic map (p(2) => .., p(1) => ..)`.
#[test]
fn generic_pieces() {
    transcript("generic_pieces", 0);
}

/// A subtype of time (`delay_length`): its left bound is the default value, and a value
/// outside its range stops the run.
#[test]
fn time_subtype() {
    transcript("time_subtype", 3);
}

/// Arrays of records with open elements.
#[test]
fn record_arrays() {
    transcript("record_arrays", 0);
}

/// Real signals: examined, forced, and written to the waveform file.
#[test]
fn reals() {
    let dir = transcript("reals", 0);
    let vcd = std::fs::read_to_string(dir.join("r.vcd")).unwrap();
    assert!(vcd.contains("$var real 64 p0 x $end"), "{vcd}");
    assert!(vcd.contains("\nr7.25 p0\n"), "{vcd}");
}

/// Runs `tests/<name>.do` with the tests directory as `$1` and compares the transcript.
fn transcript(name: &str, code: i32) -> std::path::PathBuf {
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let dir = std::env::temp_dir().join(format!("vdbg-test-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let script = format!("do {0}/{name}.do {0}", tests.display());
    let out = Command::new(env!("CARGO_BIN_EXE_vdbg"))
        .args(["vsim", "-c", "-do", &script])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(code));
    let out = String::from_utf8(out.stdout).unwrap();
    let out = out.replace(tests.to_str().unwrap(), "<tests>");
    let golden = tests.join(format!("{name}.transcript"));
    if std::env::var_os("VDBG_BLESS").is_some() {
        std::fs::write(&golden, &out).unwrap();
    }
    assert_eq!(out, std::fs::read_to_string(&golden).unwrap_or_default());
    dir
}

/// Verilog alone: the `$display` lines were checked against Icarus Verilog 12.
#[test]
fn verilog() {
    check_verilog("verilog", "ops_tb", false);
    check_verilog("verilog", "vcounter_tb", false);
}

/// Macros, generate, tasks, functions, ports declared in the body, connections by position:
/// the same `$display` lines as Icarus Verilog 12.
#[test]
fn verilog_generate() {
    check_verilog("verilog_gen", "gen_tb", false);
}

/// `` `include ``, `+incdir+`, `+define+`, `$readmemh`, plusargs, a function in a constant: the
/// same `$display` lines as Icarus Verilog 12.
#[test]
fn verilog_include() {
    let inc = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inc");
    check_verilog_with(
        "verilog_inc",
        "inc_tb",
        false,
        &[
            &format!("+incdir+{}", inc.display()),
            "+define+FROM_COMMAND_LINE=7",
        ],
        &["+LIMIT=3", "+verbose"],
        &["verilog_inc.hex", "verilog_inc.bin"],
    );
}

/// Names across the hierarchy (`dut.cnt`, `hier_tb.limit`): the same `$display` lines as
/// Icarus Verilog 12.
#[test]
fn verilog_hierarchy() {
    check_verilog("verilog_hier", "hier_tb", false);
}

/// `$write` on one line, `$random` as IEEE 1364 gives it, indexes with unknown bits, the
/// ports of an instance in the waveform: the same `$display` lines as Icarus Verilog 12.
#[test]
fn verilog_system_tasks() {
    check_verilog("verilog_sys", "sys_tb", false);
}

/// Texts as parameters, delays in assignments, `$monitor`, events, `disable`, gates, files,
/// `defparam`, several dimensions, names into generate blocks: the lines of Icarus Verilog 12.
#[test]
fn verilog_more() {
    check_verilog_with(
        "verilog_more",
        "text_tb",
        false,
        &[],
        &[],
        &["verilog_inc.hex"],
    );
    for top in ["delay_tb", "misc_tb", "defparam_tb", "dims_tb", "names_tb"] {
        check_verilog("verilog_more", top, false);
    }
}

/// Real numbers in Verilog: the lines of Icarus Verilog 12.
#[test]
fn verilog_real() {
    check_verilog("verilog_real", "real_tb", false);
}

/// `fork` and `join`, `assert`, `$error` and its kin, supply nets, implicit wires.
#[test]
fn systemverilog_more() {
    check_verilog("sv_more", "fork_tb", false);
    check_verilog("sv_more", "assert_tb", false);
    check_verilog("sv_more", "string_tb", false);
}

/// SystemVerilog for RTL (packages, `typedef`, `enum`, packed structs, casts, `inside`,
/// `++`, `break`, `return`, `.*`): the same `$display` lines as Verilator 5.020.
#[test]
fn systemverilog_basics() {
    check_verilog("sv_basic", "sv_basic_tb", false);
}

/// A VHDL entity instantiated from a Verilog testbench; the values were checked by hand.
#[test]
fn vhdl_in_verilog() {
    check_verilog("vhdl_in_verilog", "vhdl_in_verilog_tb", true);
}

/// A Verilog module instantiated from VHDL.
#[test]
fn mixed_language() {
    check_verilog("mixed_lang", "mix_tb", true);
}

/// The commands of a `wave.do` saved by ModelSim, `radix`, `describe`, `find`, `change`,
/// `onbreak` and `onfinish exit`.
#[test]
fn parity() {
    transcript("parity", 0);
}

/// `vdbg test` runs each testbench of the project, says which fail and writes a JUnit report.
#[test]
fn project_testbenches() {
    let dir = std::env::temp_dir().join(format!("vdbg-test-tests-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let bench = |name: &str, body: &str| {
        let text = format!(
            "entity {name} is end;\narchitecture a of {name} is begin\n  \
             -- @verifies R-{name}, R-all\n  \
             process begin wait for 1 ns; {body}; wait; end process;\nend;\n"
        );
        std::fs::write(dir.join(format!("{name}.vhd")), text).unwrap();
    };
    std::fs::write(dir.join("vfl.toml"), "").unwrap();
    std::fs::write(
        dir.join("dut.vhd"),
        "-- @req R-good_tb: one\n-- @req R-bad_tb: two\n-- @req R-all: three\n\
         -- @req R-none: four\nentity dut is port (a : in bit); end;\n",
    )
    .unwrap();
    bench("good_tb", "report \"fine\"");
    bench("bad_tb", "assert false report \"boom\" severity error");
    let vdbg = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_vdbg"))
            .arg("test")
            .args(args)
            .current_dir(&dir)
            .output()
            .unwrap()
    };
    let out = vdbg(&["-junit", "report.xml"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(
        text.contains("# PASS work.good_tb") && text.contains("# FAIL work.bad_tb"),
        "{text}"
    );
    assert!(
        text.contains("** Error: boom") && !text.contains("fine"),
        "{text}"
    );
    // What the `@verifies` of the testbenches say of each `@req`.
    for line in [
        "# requirements: 1 verified, 2 failed, 1 not tested",
        "R-good_tb verified by work.good_tb",
        "R-bad_tb FAILED in work.bad_tb",
        "R-all FAILED in work.bad_tb",
        "R-none not tested",
    ] {
        assert!(text.contains(line), "{line}\n{text}");
    }
    let xml = std::fs::read_to_string(dir.join("report.xml")).unwrap();
    assert!(xml.contains("tests=\"2\" failures=\"1\""), "{xml}");
    assert!(
        xml.contains("<property name=\"requirements\" value=\"R-good_tb, R-all\"/>"),
        "{xml}"
    );
    assert!(
        xml.contains("<failure message=\"** Error: boom\">"),
        "{xml}"
    );
    let out = vdbg(&["good"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    // A testbench that never ends is stopped and fails.
    let text = "entity loop_tb is end;\narchitecture a of loop_tb is\n  signal c : bit;\nbegin\n  \
                c <= not c after 1 ns;\nend;\n";
    std::fs::write(dir.join("loop_tb.vhd"), text).unwrap();
    let out = vdbg(&["-timeout", "1", "loop"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("stopped after 1 s"), "{text}");
    std::fs::remove_dir_all(&dir).ok();
}

/// `vdbg check` reports the errors of every file of the project, and only checks.
#[test]
fn project_check() {
    let dir = std::env::temp_dir().join(format!("vdbg-test-check-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("vfl.toml"), "").unwrap();
    std::fs::write(
        dir.join("ok.vhd"),
        "entity ok is end;\narchitecture a of ok is begin end;\n",
    )
    .unwrap();
    let vdbg = || {
        Command::new(env!("CARGO_BIN_EXE_vdbg"))
            .arg("check")
            .current_dir(&dir)
            .output()
            .unwrap()
    };
    let out = vdbg();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let bad = "entity bad is end;\narchitecture a of bad is begin\n  x <= '1';\nend;\n";
    std::fs::write(dir.join("bad.vhd"), bad).unwrap();
    let out = vdbg();
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("bad.vhd(3): `x` is not declared"), "{text}");
    assert!(
        text.contains("2 files of the project") && text.contains("1 error(s)"),
        "{text}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A fatal error at run time still writes the waveforms of `-wlf`: the run that failed is
/// the one to look at.
#[test]
fn fatal_keeps_waves() {
    let dir = std::env::temp_dir().join(format!("vdbg-test-fatal-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let text = "entity f is end;\narchitecture a of f is\n  type arr is array (0 to 3) of integer;\n  \
        signal s : arr;\nbegin\n  process begin\n    for n in 0 to 9 loop\n      wait for 1 ns;\n      \
        s(n) <= n;\n    end loop;\n    wait;\n  end process;\nend;\n";
    std::fs::write(dir.join("f.vhd"), text).unwrap();
    run(&dir, &["vlib", "work"]);
    run(&dir, &["vcom", "f.vhd"]);
    let out = Command::new(env!("CARGO_BIN_EXE_vdbg"))
        .args(["vsim", "-c", "-wlf", "f.wlf", "-do", "run -all; quit", "f"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&out.stdout).contains("** Fatal: index out of range"));
    assert!(dir.join("f.wlf").is_file(), "no f.wlf");
}

/// `vcom` runs at the same time into one library (`make -j`) each keep their files.
#[test]
fn parallel_vcom() {
    let dir = std::env::temp_dir().join(format!("vdbg-test-parallel-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    run(&dir, &["vlib", "work"]);
    let names: Vec<String> = (0..12).map(|i| format!("e{i}")).collect();
    for name in &names {
        let text = format!("entity {name} is end;\narchitecture a of {name} is begin end;\n");
        std::fs::write(dir.join(format!("{name}.vhd")), text).unwrap();
    }
    std::thread::scope(|s| {
        for name in &names {
            let dir = &dir;
            s.spawn(move || run(dir, &["vcom", "-quiet", &format!("{name}.vhd")]));
        }
    });
    let list = run(&dir, &["vdir"]);
    for name in &names {
        assert!(
            list.contains(&format!("ENTITY {name}\n")),
            "{name} lost:\n{list}"
        );
    }
}
