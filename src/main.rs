//! vdbg: a compiled VHDL simulator with ModelSim/Questa compatible commands.
//!
//! One binary serves `vlib`, `vmap`, `vcom` and `vsim`: as `vdbg <command>`,
//! or under the command's own name through a link to the binary.

mod cg;
mod rt;

use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use vfl_sema::{Analysis, FileInput, codes};
use vfl_syntax::{Standard, parse};

/// The file of a library directory that lists its sources: `<standard>\t<path>` per line.
/// shortcut: a library holds source paths, re-analyzed by `vsim`; store compiled
/// units when start-up time on large designs calls for it.
const SOURCES: &str = "_vdbg_sources";

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().collect();
    let invoked = Path::new(&args.remove(0))
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let command = match invoked.as_str() {
        "vlib" | "vmap" | "vcom" | "vlog" | "vsim" | "vdel" => invoked,
        _ if !args.is_empty() => args.remove(0),
        _ => String::new(),
    };
    let result = match command.as_str() {
        "vlib" => vlib(&args),
        "vmap" => vmap(&args),
        "vcom" => vcom(&args),
        "vlog" => vlog(&args),
        "vsim" => vsim(&args),
        "run" => run_project(&args),
        "vdel" => vdel(&args),
        "clean" => clean(libraries().into_iter().map(|(_, dir)| dir)),
        _ => Err("usage: vdbg <run|vlib|vmap|vcom|vlog|vsim|vdel|clean> [arguments]".into()),
    };
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("** Error: {e}");
            ExitCode::from(2)
        }
    }
}

/// The logical libraries: `modelsim.ini` mappings, and `work` in the current directory.
fn libraries() -> Vec<(String, PathBuf)> {
    let mut libs = vec![("work".to_string(), PathBuf::from("work"))];
    let ini = std::fs::read_to_string("modelsim.ini").unwrap_or_default();
    let mut in_library = false;
    for line in ini.lines().map(str::trim) {
        if line.starts_with('[') {
            in_library = line.eq_ignore_ascii_case("[library]");
        } else if let (true, Some((name, path))) =
            (in_library && !line.starts_with(';'), line.split_once('='))
        {
            let name = name.trim().to_ascii_lowercase();
            libs.retain(|(n, _)| *n != name);
            libs.push((name, PathBuf::from(path.trim())));
        }
    }
    libs
}

fn library_dir(name: &str) -> PathBuf {
    let name = name.to_ascii_lowercase();
    libraries()
        .into_iter()
        .find(|(n, _)| *n == name)
        .map_or(PathBuf::from(name), |(_, p)| p)
}

/// The sources of a library: the VHDL standard of each, or `verilog`, and its path.
fn source_lines(dir: &Path) -> Vec<(String, PathBuf)> {
    let text = std::fs::read_to_string(dir.join(SOURCES)).unwrap_or_default();
    text.lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(tag, path)| (tag.to_string(), PathBuf::from(path)))
        .collect()
}

fn sources(dir: &Path) -> Vec<(Standard, PathBuf)> {
    let vhdl = |(tag, path): (String, PathBuf)| {
        Some((Standard::ALL.into_iter().find(|s| s.as_str() == tag)?, path))
    };
    source_lines(dir).into_iter().filter_map(vhdl).collect()
}

/// Adds `files` to the sources of a library, in place of their previous compilation.
fn record(lib: &str, tag: &str, files: Vec<PathBuf>) -> Result<(), String> {
    let dir = library_dir(lib);
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create library `{lib}`: {e}"))?;
    let mut list = source_lines(&dir);
    list.retain(|(_, p)| !files.contains(p));
    list.extend(files.into_iter().map(|p| (tag.to_string(), p)));
    let text: String = list
        .iter()
        .map(|(t, p)| format!("{t}\t{}\n", p.display()))
        .collect();
    std::fs::write(dir.join(SOURCES), text)
        .map_err(|e| format!("cannot write library `{lib}`: {e}"))
}

/// `vlog [-work <library>] <file>...`: checks Verilog files and adds them to a library.
fn vlog(args: &[String]) -> Result<ExitCode, String> {
    let (mut lib, mut files) = ("work".to_string(), vec![]);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-work" => {
                lib = it
                    .next()
                    .ok_or("vlog: -work needs a library")?
                    .to_ascii_lowercase()
            }
            a if a.starts_with('-') || a.starts_with('+') => {}
            path => files.push(
                std::fs::canonicalize(path)
                    .map_err(|e| format!("vlog: cannot open `{path}`: {e}"))?,
            ),
        }
    }
    if files.is_empty() {
        return Err("usage: vlog [-work <library>] <file>...".into());
    }
    let mut errors = 0;
    for path in &files {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("vlog: cannot read `{}`: {e}", path.display()))?;
        let standard = vfl_verilog_syntax::default_standard_for_extension(
            path.extension().and_then(|e| e.to_str()).unwrap_or("v"),
        )
        .unwrap_or_default();
        let parsed = vfl_verilog_syntax::parse(&text, standard);
        let lines = vfl_syntax::LineIndex::new(&text);
        for e in parsed.errors() {
            println!(
                "** Error: {}({}): {}",
                path.display(),
                lines.line(e.range.start()) + 1,
                e.message
            );
            errors += 1;
        }
        for m in vfl_verilog_syntax::summary::modules_of(&parsed) {
            println!("-- Compiling module {}", m.name);
        }
    }
    if errors > 0 {
        println!("** Error: vlog failed with {errors} error(s).");
        return Ok(ExitCode::from(2));
    }
    record(&lib, "verilog", files)?;
    Ok(ExitCode::SUCCESS)
}

fn vlib(args: &[String]) -> Result<ExitCode, String> {
    let [name] = args else {
        return Err("usage: vlib <library>".into());
    };
    std::fs::create_dir_all(name).map_err(|e| format!("vlib: cannot create `{name}`: {e}"))?;
    Ok(ExitCode::SUCCESS)
}

fn vmap(args: &[String]) -> Result<ExitCode, String> {
    let [name, path] = args else {
        return Err("usage: vmap <library> <directory>".into());
    };
    // Only the library's own line changes: the file may be ModelSim's, with other sections.
    let ini = std::fs::read_to_string("modelsim.ini").unwrap_or_default();
    let mut lines: Vec<String> = vec![];
    let (mut in_library, mut section) = (false, None);
    for line in ini.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            in_library = t.eq_ignore_ascii_case("[library]");
            section = section.or(in_library.then_some(lines.len() + 1));
        } else if in_library
            && t.split_once('=')
                .is_some_and(|(n, _)| n.trim().eq_ignore_ascii_case(name))
        {
            continue;
        }
        lines.push(line.to_string());
    }
    let at = section.unwrap_or_else(|| {
        lines.push("[Library]".into());
        lines.len()
    });
    lines.insert(at, format!("{name} = {path}"));
    std::fs::write("modelsim.ini", lines.join("\n") + "\n").map_err(|e| format!("vmap: {e}"))?;
    Ok(ExitCode::SUCCESS)
}

/// `vdel -all [-lib <library>]`: deletes a library.
fn vdel(args: &[String]) -> Result<ExitCode, String> {
    let lib = args
        .iter()
        .position(|a| a == "-lib")
        .and_then(|i| args.get(i + 1))
        .map_or("work", |s| s.as_str());
    if !args.iter().any(|a| a == "-all") {
        // shortcut: a library is a list of sources, so single units cannot be deleted; needs stored units.
        return Err("vdel: only `vdel -all [-lib <library>]` is supported yet".into());
    }
    clean(std::iter::once(library_dir(lib)))
}

/// Removes what vdbg wrote in library directories, and the directories it leaves empty.
/// Other files are never touched: a directory may be shared with another tool.
fn clean(dirs: impl Iterator<Item = PathBuf>) -> Result<ExitCode, String> {
    for dir in dirs.filter(|d| d.is_dir()) {
        let list = dir.join(SOURCES);
        if list.exists() {
            std::fs::remove_file(&list)
                .map_err(|e| format!("cannot remove `{}`: {e}", list.display()))?;
        }
        match std::fs::remove_dir(&dir) {
            Ok(()) => println!("-- Removed library {}", dir.display()),
            Err(_) => println!(
                "-- Kept {}: it holds files that vdbg did not write",
                dir.display()
            ),
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Parses and analyzes the sources of every library. Returns the analysis and how many errors `report` saw.
/// The sources of every library, with `extra` in place of their previous compilation.
fn library_files(extra: &[(String, Standard, PathBuf)]) -> Vec<(String, Standard, PathBuf)> {
    let mut files: Vec<(String, Standard, PathBuf)> = vec![];
    for (lib, dir) in libraries() {
        files.extend(sources(&dir).into_iter().map(|(s, p)| (lib.clone(), s, p)));
    }
    files.retain(|(_, _, p)| !extra.iter().any(|e| e.2 == *p));
    files.extend(extra.iter().cloned());
    files
}

fn analyze(
    files: &[(String, Standard, PathBuf)],
    report: impl Fn(&Path) -> bool,
) -> Result<(Analysis, usize), String> {
    let (mut inputs, mut errors): (Vec<FileInput>, _) = (vec![], 0);
    for (lib, std, path) in files {
        // A file compiled into several libraries is one input.
        if let Some(seen) = inputs.iter_mut().find(|i| i.path == *path) {
            seen.libraries.push(lib.clone());
            continue;
        }
        let bytes =
            std::fs::read(path).map_err(|e| format!("cannot read `{}`: {e}", path.display()))?;
        let text: String = String::from_utf8(bytes)
            .unwrap_or_else(|e| e.into_bytes().iter().map(|&b| b as char).collect());
        let parsed = parse(&text, *std);
        if report(path) {
            let lines = vfl_syntax::LineIndex::new(&text);
            for e in parsed.errors() {
                println!(
                    "** Error: {}({}): {}",
                    path.display(),
                    lines.line(e.range.start()) + 1,
                    e.message
                );
                errors += 1;
            }
        }
        inputs.push(FileInput {
            path: path.clone(),
            text: Arc::from(text.as_str()),
            green: parsed.green().clone(),
            libraries: vec![lib.clone()],
        });
    }
    let analysis = Analysis::new(inputs);
    // What a simulator must refuse; vfl's other diagnostics are lint.
    let fatal = [
        codes::UNRESOLVED_NAME,
        codes::UNRESOLVED_UNIT,
        codes::UNKNOWN_LIBRARY,
        codes::DUPLICATE_DECLARATION,
        codes::TYPE_MISMATCH,
        codes::NO_MATCHING_OVERLOAD,
    ];
    for d in analysis
        .diagnostics()
        .iter()
        .filter(|d| fatal.contains(&d.code))
    {
        let file = &analysis.files()[d.file as usize];
        if report(&file.path) {
            println!(
                "** Error: {}({}): {}",
                file.path.display(),
                file.line_index.line(d.range.start()) + 1,
                d.message
            );
            errors += 1;
        }
    }
    Ok((analysis, errors))
}

fn vcom(args: &[String]) -> Result<ExitCode, String> {
    let (mut lib, mut std, mut files) = ("work".to_string(), Standard::Vhdl2008, vec![]);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-work" => {
                lib = it
                    .next()
                    .ok_or("vcom: -work needs a library")?
                    .to_ascii_lowercase()
            }
            "-87" | "-93" | "-2002" => std = Standard::Vhdl1993,
            "-2008" => std = Standard::Vhdl2008,
            "-2019" => std = Standard::Vhdl2019,
            a if a.starts_with('-') => {}
            path => files.push(
                std::fs::canonicalize(path)
                    .map_err(|e| format!("vcom: cannot open `{path}`: {e}"))?,
            ),
        }
    }
    if files.is_empty() {
        return Err("usage: vcom [-work <library>] [-93|-2008|-2019] <file>...".into());
    }
    let new: Vec<_> = files
        .iter()
        .map(|p| (lib.clone(), std, p.clone()))
        .collect();
    let (analysis, errors) = analyze(&library_files(&new), |p| files.iter().any(|f| f == p))?;
    for unit in analysis.units() {
        if files.contains(&analysis.files()[unit.file as usize].path) {
            println!("-- Compiling {} {}", unit.kind.describe(), unit.name);
        }
    }
    if errors > 0 {
        println!("** Error: vcom failed with {errors} error(s).");
        return Ok(ExitCode::from(2));
    }
    record(&lib, std.as_str(), files)?;
    Ok(ExitCode::SUCCESS)
}

/// A time such as `100`, `100 ns` or `10ps`, in femtoseconds; the default unit is ns.
fn parse_time(words: &[&str]) -> Option<u64> {
    let text = words.concat().to_ascii_lowercase();
    let digits = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = match &text[digits.len()..] {
        "fs" => 1,
        "ps" => 1_000,
        "" | "ns" => rt::FS_PER_NS,
        "us" => 1_000_000_000,
        "ms" => 1_000_000_000_000,
        "sec" | "s" => 1_000_000_000_000_000,
        _ => return None,
    };
    Some((digits.parse::<f64>().ok()? * unit as f64).round() as u64)
}

fn vsim(args: &[String]) -> Result<ExitCode, String> {
    let (mut top, mut script, mut generics, mut console) = (None, vec![], vec![], false);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-c" | "-batch" => console = true,
            "-do" => {
                let cmd = it.next().ok_or("vsim: -do needs a command or a file")?;
                script.push(std::fs::read_to_string(cmd).unwrap_or_else(|_| cmd.clone()));
            }
            "-t" | "-L" | "-lib" | "-l" | "-wlf" => _ = it.next(),
            a if a.starts_with("-g") || a.starts_with("-G") => {
                let (name, value) = a[2..]
                    .split_once('=')
                    .ok_or_else(|| format!("vsim: malformed generic `{a}`"))?;
                generics.push((name.to_string(), value.to_string()));
            }
            a if a.starts_with('-') => {}
            name => top = Some(name.to_string()),
        }
    }
    let top = top.ok_or("usage: vsim -c [-do <commands>] [-g<name>=<value>] <top>")?;
    println!("# vsim {}", args.join(" "));
    if !console {
        println!("# The graphical interface is not available yet: running as with -c.");
    }
    let is_verilog = |(tag, path): (String, PathBuf)| (tag == "verilog").then_some(path);
    let verilog: Vec<PathBuf> = libraries()
        .iter()
        .flat_map(|(_, dir)| source_lines(dir))
        .filter_map(is_verilog)
        .collect();
    simulate(&library_files(&[]), &verilog, &top, &generics, &script)
}

/// `vdbg run <top>`: simulates a top of the vfl project around the current directory. vfl finds
/// the files, their libraries and their order, so there is nothing to compile or map first.
fn run_project(args: &[String]) -> Result<ExitCode, String> {
    let usage = "usage: vdbg run [-g<name>=<value>] [-do <commands>] <top>";
    let (mut top, mut script, mut generics) = (None, vec![], vec![]);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-do" => {
                let cmd = it.next().ok_or("run: -do needs a command or a file")?;
                script.push(std::fs::read_to_string(cmd).unwrap_or_else(|_| cmd.clone()));
            }
            a if a.starts_with("-g") => {
                let (name, value) = a[2..]
                    .split_once('=')
                    .ok_or_else(|| format!("run: malformed generic `{a}`"))?;
                generics.push((name.to_string(), value.to_string()));
            }
            a if a.starts_with('-') => return Err(format!("run: unknown option `{a}`\n{usage}")),
            name => top = Some(name.to_string()),
        }
    }
    let top = top.ok_or(usage)?;
    if script.is_empty() {
        script.push("run -all; quit".into());
    }
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let project = vfl_project::Project::load(vfl_project::find_root(&cwd))
        .map_err(|e| format!("run: {e}"))?;
    for (path, why) in &project.unreadable {
        println!("** Warning: cannot read `{}`: {why}", path.display());
    }
    // Only what the top needs: an error in an unrelated file of the project does not matter.
    let order =
        vfl_project::compile_order(&project, Some(&top)).map_err(|e| format!("run: {e}"))?;
    let (vhdl, verilog): (Vec<_>, Vec<_>) = order
        .steps
        .into_iter()
        .partition(|s| s.language == vfl_project::Language::Vhdl);
    let verilog: Vec<PathBuf> = verilog.into_iter().map(|s| s.path).collect();
    let standard = project.config.standard();
    let files: Vec<_> = vhdl
        .into_iter()
        .map(|s| (s.library.to_ascii_lowercase(), standard, s.path))
        .collect();
    println!(
        "# vdbg run {}: {} files of the project at {}",
        args.join(" "),
        files.len() + verilog.len(),
        project.root.dir.display()
    );
    simulate(
        &files,
        &verilog,
        top.rsplit('.').next().unwrap_or(&top),
        &generics,
        &script,
    )
}

/// Elaborates `top` from `files` and runs the commands of `script`, then those of the standard input.
fn simulate(
    files: &[(String, Standard, PathBuf)],
    verilog: &[PathBuf],
    top: &str,
    generics: &[(String, String)],
    script: &[String],
) -> Result<ExitCode, String> {
    let (analysis, errors) = analyze(files, |_| true)?;
    if errors > 0 {
        return Err("vsim: the design has errors".into());
    }
    let mut design =
        cg::build(&analysis, verilog, top, generics).map_err(|e| format!("(vsim) {e}"))?;
    let k = &mut design.k;
    println!("# Loading {top}");

    // shortcut: a line-oriented subset of the commands, not Tcl; replace with a Tcl
    // interpreter when `.do` scripts with variables, procs or control flow must run.
    let run = |k: &mut rt::Kernel, line: &str| -> Option<ExitCode> {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            [] => {}
            ["run"] => k.run(Some(k.now + 100 * rt::FS_PER_NS)),
            ["run", "-all" | "-a"] => k.run(None),
            ["run", time @ ..] => match parse_time(time) {
                Some(t) => k.run(Some(k.now + t)),
                None => println!("# ** Error: run: invalid time `{}`", time.join(" ")),
            },
            ["quit" | "exit", rest @ ..] => {
                let code = rest
                    .iter()
                    .position(|w| *w == "-code")
                    .and_then(|i| rest.get(i + 1)?.parse::<u8>().ok());
                return Some(ExitCode::from(code.unwrap_or(0)));
            }
            ["vcd", "file", path] => {
                if let Err(e) = k.open_vcd(path) {
                    println!("# ** Error: vcd file: {e}");
                }
            }
            ["echo", text @ ..] => println!("# {}", text.join(" ")),
            // Every signal is dumped and logged, so these have nothing to do yet.
            [
                "vcd" | "log" | "add" | "onerror" | "onbreak" | "onfinish" | "transcript" | "view",
                ..,
            ] => {}
            [cmd, ..] => {
                println!("# ** Warning: the command `{cmd}` is not supported yet; ignored.")
            }
        }
        if k.finished {
            println!("# End time: {}  Errors: {}", rt::fmt_time(k.now), k.errors);
        }
        None
    };
    let lines = script
        .iter()
        .flat_map(|s| s.lines())
        .map(str::to_string)
        .collect::<Vec<_>>();
    let stdin = std::io::stdin().lock().lines().map_while(Result::ok);
    for line in lines.into_iter().chain(stdin) {
        let line = line.split('#').next().unwrap_or_default().to_string();
        for command in line.split(';') {
            if let Some(code) = run(k, command) {
                return Ok(code);
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}
