//! The command line, described for clap: what each command takes, and its help.
//!
//! ModelSim writes its options with one dash (`-work`, `-2008`, `-do`) and has forms of its
//! own (`+incdir+<dir>`, `+<plusarg>`). [`parse`] brings them to what clap reads, so that
//! scripts written for ModelSim run as they are; the help shows the ModelSim spelling.

use std::path::PathBuf;

use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand};

/// A VHDL, Verilog and SystemVerilog simulator and debugger that takes the commands of
/// ModelSim and Questa.
///
/// The commands are also those of a script (`vsim -do`). A link to this program named
/// `vlib`, `vmap`, `vcom`, `vlog`, `vsim` or `vdel` runs that command.
#[derive(Parser)]
#[command(name = "vdbg", version, max_term_width = 100)]
#[command(
    after_help = "Options are written with one dash, as ModelSim does: `vdbg vcom -2008 \
    -work lib a.vhd`. Two dashes work too. `vdbg <command> -help` describes a command."
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub enum Command {
    /// Simulate a top of the vfl project around the current directory
    ///
    /// The sources, their libraries and their order come from the project (`vfl.toml`):
    /// no `vlib`, `vcom` nor `vlog` is needed. Without `-do`, runs to the end and quits.
    /// A vendor library the design uses and the project lacks (`altera_mf`, `lpm`,
    /// `altera`, `unisim`...) is taken from a library compiled in the current directory or
    /// `modelsim.ini`, else, for Intel's, from Quartus (`QUARTUS_ROOTDIR`, or a default
    /// installation folder).
    #[command(after_help = PLUSARGS)]
    Run(Run),
    /// Run the testbenches of the vfl project around the current directory, at once
    ///
    /// A testbench is an entity or a module without ports; when configurations of it
    /// exist, each configuration is run in its place. Each runs to its end in a process of
    /// its own, as `vdbg run` does. One fails when it reports an error or a failure
    /// (`** Error`, `** Failure`, `** Fatal`) or cannot be loaded; then vdbg exits with 1.
    /// The output of a testbench is shown only when it fails.
    Test(Test),
    /// Check every file of the vfl project around the current directory, as `vcom` and
    /// `vlog` would, and run nothing
    ///
    /// Errors are shown as `vcom` shows them; vdbg exits with 1 when there is one.
    Check(Check),
    /// Create a library
    Vlib(Vlib),
    /// Give a library the directory that holds it
    ///
    /// The mapping is written to `modelsim.ini` in the current directory, in the form
    /// that ModelSim reads.
    Vmap(Vmap),
    /// Compile VHDL files into a library
    ///
    /// Syntax and name errors are reported as `** Error: file(line): ...`. Options that
    /// are not listed here are ignored with a warning.
    Vcom(Vcom),
    /// Compile Verilog and SystemVerilog files into a library
    ///
    /// Options that are not listed here are ignored with a warning.
    #[command(after_help = "ModelSim forms:\n  \
        +incdir+<dir>[+<dir>]        The same as -incdir, for each directory\n  \
        +define+<name>[=<value>]     The same as -define")]
    Vlog(Vlog),
    /// Load a design and simulate it, in a window or on the command line
    ///
    /// Without `-c`, opens the window. With `-c`, runs the scripts of `-do`, then reads
    /// commands from the standard input. Without a top, a script may load one itself:
    /// `vsim -c -do "vcom a.vhd; vsim tb; run -all; quit"`. Options that are not listed
    /// here are ignored with a warning.
    #[command(after_help = PLUSARGS)]
    Vsim(Vsim),
    /// Delete a library
    Vdel(Vdel),
    /// List the design units of the libraries
    Vdir(Vdir),
    /// Delete every library of the current directory and of `modelsim.ini`
    ///
    /// Only what vdbg wrote is removed: a directory that holds other files is kept.
    Clean(Clean),
}

const PLUSARGS: &str = "ModelSim forms:\n  \
    +<name>[=<value>]            A plusarg, for $test$plusargs and $value$plusargs";

#[derive(Args)]
pub struct Run {
    /// Open the window on the loaded design, as `vsim` does, and run nothing by itself
    #[arg(long)]
    pub gui: bool,
    /// Commands, or a file of commands, to run once the design is loaded
    #[arg(long = "do", value_name = "COMMANDS|FILE")]
    pub scripts: Vec<String>,
    /// Give a value to every generic of that name that no generic map sets, or to the one
    /// of an instance: `-gWIDTH=8`, `-g/tb/dut/WIDTH=8`
    #[arg(short = 'g', value_name = "NAME=VALUE")]
    pub generics: Vec<String>,
    /// The same, and it also replaces the value that a generic map gives: `-GWIDTH=8`
    #[arg(short = 'G', value_name = "NAME=VALUE")]
    pub forced: Vec<String>,
    #[arg(long = "plusarg", hide = true)]
    pub plusargs: Vec<String>,
    /// The top: an entity or a module, as `tb` or `lib.tb`
    pub top: String,
}

#[derive(Args)]
pub struct Vlib {
    /// The directory of the library, created if needed
    pub library: String,
}

#[derive(Args)]
pub struct Vmap {
    /// The name of the library in the sources
    pub library: String,
    /// The directory that holds it
    pub directory: String,
}

#[derive(Args)]
pub struct Vcom {
    /// The library to compile into
    #[arg(long, value_name = "LIBRARY", default_value = "work")]
    pub work: String,
    /// Read the files as VHDL-1987 (read as VHDL-1993)
    #[arg(long = "87")]
    pub v87: bool,
    /// Read the files as VHDL-1993
    #[arg(long = "93")]
    pub v93: bool,
    /// Read the files as VHDL-2002 (read as VHDL-1993)
    #[arg(long = "2002")]
    pub v2002: bool,
    /// Read the files as VHDL-2008 (the default)
    #[arg(long = "2008")]
    pub v2008: bool,
    /// Read the files as VHDL-2019
    #[arg(long = "2019")]
    pub v2019: bool,
    /// The VHDL files, in the order of their dependencies
    #[arg(required = true, value_name = "FILE")]
    pub files: Vec<PathBuf>,
}

#[derive(Args)]
pub struct Vlog {
    /// The library to compile into
    #[arg(long, value_name = "LIBRARY", default_value = "work")]
    pub work: String,
    /// A directory where `include looks for files
    #[arg(long, value_name = "DIR")]
    pub incdir: Vec<String>,
    /// Define a macro, as `define does
    #[arg(long, value_name = "NAME[=VALUE]")]
    pub define: Vec<String>,
    /// Accepted: every file is read as SystemVerilog
    #[arg(long)]
    pub sv: bool,
    /// The Verilog and SystemVerilog files
    #[arg(required = true, value_name = "FILE")]
    pub files: Vec<PathBuf>,
}

#[derive(Args)]
pub struct Check {}

#[derive(Args)]
pub struct Test {
    /// How many testbenches run at the same time [default: the number of processors]
    #[arg(short = 'j', long, value_name = "N")]
    pub jobs: Option<usize>,
    /// Stop a testbench that runs longer than this many seconds; it fails then
    #[arg(long, value_name = "SECONDS")]
    pub timeout: Option<f64>,
    /// Also write the results to this file as JUnit XML, the report CI services read, with
    /// the `@req` requirements each testbench verifies (`-- @verifies ID` in it)
    #[arg(long, value_name = "FILE")]
    pub junit: Option<PathBuf>,
    /// Give a value to a generic in every testbench, as `run -g` does
    #[arg(short = 'g', value_name = "NAME=VALUE")]
    pub generics: Vec<String>,
    /// The same, and it also replaces the value that a generic map gives, as `run -G`
    #[arg(short = 'G', value_name = "NAME=VALUE")]
    pub forced: Vec<String>,
    /// Run only the testbenches whose name (`lib.name`) contains one of these words
    pub filters: Vec<String>,
}

#[derive(Args, Clone)]
pub struct Vsim {
    /// Command line mode: no window
    #[arg(short = 'c')]
    pub console: bool,
    /// The same as -c
    #[arg(long)]
    pub batch: bool,
    /// Accepted: the window opens unless -c or -batch is given
    #[arg(long)]
    pub gui: bool,
    /// Commands, or a file of commands, to run at start-up; may be given several times
    #[arg(long = "do", value_name = "COMMANDS|FILE")]
    pub scripts: Vec<String>,
    /// Give a value to every generic of that name that no generic map sets, or to the one
    /// of an instance: `-gWIDTH=8`, `-g/tb/dut/WIDTH=8`
    #[arg(short = 'g', value_name = "NAME=VALUE")]
    pub generics: Vec<String>,
    /// The same, and it also replaces the value that a generic map gives: `-GWIDTH=8`
    #[arg(short = 'G', value_name = "NAME=VALUE")]
    pub forced: Vec<String>,
    /// Compile the design so that breakpoints and `step` work (about 15% slower)
    #[arg(long)]
    pub debug: bool,
    /// The same as -debug, as older ModelSim scripts ask for it
    #[arg(long)]
    pub novopt: bool,
    /// Questa's optimizer options: `-voptargs=+acc` is the same as -debug
    #[arg(long, value_name = "OPTIONS", allow_hyphen_values = true)]
    pub voptargs: Vec<String>,
    /// Accepted and ignored: the time resolution is always 1 fs
    #[arg(short = 't', value_name = "RESOLUTION")]
    pub resolution: Option<String>,
    /// Accepted and ignored: every library of `modelsim.ini` is searched
    #[arg(short = 'L', value_name = "LIBRARY")]
    pub search: Vec<String>,
    /// Accepted and ignored: as -L
    #[arg(long, value_name = "LIBRARY")]
    pub lib: Option<String>,
    /// Accepted and ignored: no log file is written
    #[arg(short = 'l', value_name = "FILE")]
    pub log: Option<String>,
    /// Save the waveforms of every signal to this file when the design is left, for
    /// `vsim -view` (a format of vdbg's own, not ModelSim's WLF)
    #[arg(long, value_name = "FILE")]
    pub wlf: Option<String>,
    /// Open the waveforms of a file that -wlf or `dataset save` wrote, without a design
    #[arg(long, value_name = "FILE")]
    pub view: Option<String>,
    #[arg(long = "plusarg", hide = true)]
    pub plusargs: Vec<String>,
    /// The top: an entity or a module, as `tb` or `work.tb`
    pub top: Option<String>,
}

#[derive(Args)]
pub struct Vdel {
    /// Delete the whole library (the only form supported)
    #[arg(long)]
    pub all: bool,
    /// The library to delete
    #[arg(long, value_name = "LIBRARY", default_value = "work")]
    pub lib: String,
}

#[derive(Args)]
pub struct Vdir {
    /// The only library to list
    #[arg(long, value_name = "LIBRARY")]
    pub lib: Option<String>,
}

#[derive(Args)]
pub struct Clean {}

/// `NAME=VALUE`, as `-g` takes it.
pub fn generic(text: &str) -> Result<(String, String), String> {
    let (name, value) = text.split_once('=').ok_or_else(|| {
        format!(
            "malformed generic `{}`: expected <name>=<value>",
            text.trim_start_matches('!')
        )
    })?;
    Ok((name.to_string(), value.to_string()))
}

/// What `-g` and `-G` give; a name from `-G` comes with a `!` before it.
pub fn generics(plain: &[String], forced: &[String]) -> Result<Vec<(String, String)>, String> {
    let forced = forced.iter().map(|g| format!("!{g}"));
    (plain.iter().cloned().chain(forced))
        .map(|g| generic(&g))
        .collect()
}

/// The arguments of the command `name`, written as for ModelSim. `Ok(None)`: help was
/// asked for, and is printed.
pub fn parse<T: FromArgMatches>(name: &str, args: &[String]) -> Result<Option<T>, String> {
    let root = Cli::command();
    let command = root
        .find_subcommand(name)
        .ok_or_else(|| format!("internal: no command `{name}`"))?
        .clone()
        .bin_name(name);
    let args = modelsim(&command, args);
    let words = std::iter::once(name.to_string()).chain(args);
    match command.try_get_matches_from(words) {
        Ok(matches) => T::from_arg_matches(&matches)
            .map(Some)
            .map_err(|e| e.to_string()),
        Err(e) if !e.use_stderr() => {
            show(&e.render().to_string());
            Ok(None)
        }
        Err(e) => Err(one_dash(e.render().to_string().trim_end())
            .trim_start_matches("error: ")
            .to_string()),
    }
}

/// Prints a help text, with options as ModelSim writes them.
pub fn show(help: &str) {
    one_dash(help.trim_end())
        .lines()
        .for_each(|line| crate::out!("{line}"));
}

/// `--work` as `-work`.
fn one_dash(text: &str) -> String {
    text.replace("--", "-")
}

/// ModelSim's spelling to clap's: `-work` to `--work`, `+incdir+a+b` to `--incdir a
/// --incdir b`, `+name` to `--plusarg name`. An option that the command does not have is
/// left out with a warning, as scripts written for ModelSim hold many.
fn modelsim(command: &clap::Command, args: &[String]) -> Vec<String> {
    let long = |name: &str| {
        let known = |a: &clap::Arg| a.get_long() == Some(name);
        command.get_arguments().find(|a| known(a)).or_else(|| {
            // What clap adds itself.
            matches!(name, "help" | "version").then_some(&HELP)
        })
    };
    let short = |c: char| {
        let known = |a: &clap::Arg| {
            a.get_short() == Some(c) || a.get_all_short_aliases().is_some_and(|s| s.contains(&c))
        };
        command.get_arguments().find(|a| known(a))
    };
    let takes_value = |a: &clap::Arg| a.get_action().takes_values();
    let (mut out, mut it) = (vec![], args.iter());
    while let Some(arg) = it.next() {
        let mut value_follows = false;
        if let Some(plus) = arg.strip_prefix('+') {
            let (kind, rest) = plus.split_once('+').unwrap_or((plus, ""));
            match long(kind).filter(|_| matches!(kind, "incdir" | "define")) {
                Some(_) => {
                    let values = rest.split('+').filter(|v| !v.is_empty());
                    values.for_each(|v| out.push(format!("--{kind}={v}")));
                }
                None if long("plusarg").is_some() => out.push(format!("--plusarg={plus}")),
                None => crate::out!("** Warning: ({}) {arg} is ignored.", command.get_name()),
            }
        } else if let Some(name) = arg.strip_prefix("--") {
            value_follows = !name.contains('=') && long(name).is_some_and(takes_value);
            out.push(arg.clone());
        } else if let Some(name) = arg.strip_prefix('-').filter(|n| !n.is_empty()) {
            let word = name.split('=').next().unwrap_or(name);
            let first = name.chars().next().unwrap_or('-');
            if let Some(a) = long(word) {
                value_follows = !name.contains('=') && takes_value(a);
                out.push(format!("-{arg}"));
            } else if let Some(a) =
                short(first).filter(|a| name.len() == first.len_utf8() || takes_value(a))
            {
                value_follows = name.len() == first.len_utf8() && takes_value(a);
                out.push(arg.clone());
            } else {
                // Its value goes with it.
                let valued = !name.contains('=') && VALUED.contains(&word);
                let value = valued.then(|| it.next()).flatten();
                let value = value.map_or(String::new(), |v| format!(" {v}"));
                crate::out!(
                    "** Warning: ({}) option {arg}{value} is ignored.",
                    command.get_name()
                );
            }
        } else {
            out.push(arg.clone());
        }
        if value_follows {
            out.extend(it.next().cloned());
        }
    }
    out
}

/// Options of ModelSim that vdbg does not have and that take a value in the next word.
const VALUED: [&str; 12] = [
    "suppress",
    "msgmode",
    "sv_seed",
    "sv_lib",
    "onfinish",
    "modelsimini",
    "error",
    "warning",
    "note",
    "fatal",
    "logfile",
    "wlfopt",
];

static HELP: std::sync::LazyLock<clap::Arg> =
    std::sync::LazyLock::new(|| clap::Arg::new("help").action(clap::ArgAction::Help));

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn modelsim_spelling_is_read() {
        let v: Vsim = parse(
            "vsim",
            &words(
                "-c -gui -do a.do -gW=8 -GDEPTH=4 -voptargs=+acc -t ps -quiet -suppress 3009 +seed=3 -L lib work.tb",
            ),
        )
        .unwrap()
        .unwrap();
        assert!(v.console && v.voptargs == ["+acc"]);
        assert_eq!(v.scripts, ["a.do"]);
        assert_eq!(
            (v.generics, v.forced),
            (vec!["W=8".into()], vec!["DEPTH=4".to_string()])
        );
        assert_eq!(v.plusargs, ["seed=3"]);
        assert_eq!(v.top.as_deref(), Some("work.tb"));
        let v: Vlog = parse(
            "vlog",
            &words("-work lib +incdir+a+b +define+X=1 -sv a.v b.sv"),
        )
        .unwrap()
        .unwrap();
        assert_eq!((v.work.as_str(), v.files.len()), ("lib", 2));
        assert_eq!((v.incdir, v.define), (words("a b"), words("X=1")));
        let v: Vcom = parse("vcom", &words("-2008 --work lib a.vhd"))
            .unwrap()
            .unwrap();
        assert!(v.v2008 && v.work == "lib");
        assert!(parse::<Vcom>("vcom", &words("-93")).is_err());
    }

    #[test]
    fn the_definition_is_sound() {
        Cli::command().debug_assert();
    }
}
