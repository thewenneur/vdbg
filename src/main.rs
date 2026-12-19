//! vdbg: a compiled VHDL simulator with ModelSim/Questa compatible commands.
//!
//! One binary serves `vlib`, `vmap`, `vcom` and `vsim`: as `vdbg <command>`,
//! or under the command's own name through a link to the binary.

mod cg;
mod cli;
#[cfg(feature = "gui")]
mod gui;
mod memfile;
mod rt;
mod tcl;
// Only a window reads the store.
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
mod wave;

use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, mpsc};

use vfl_sema::{Analysis, DeclKind, FileInput, codes, extra_codes as extra};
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
        "vlib" | "vmap" | "vcom" | "vlog" | "vsim" | "vdel" | "vdir" => invoked,
        _ if !args.is_empty() => args.remove(0),
        _ => String::new(),
    };
    const COMMANDS: [&str; 11] = [
        "vlib", "vmap", "vcom", "vlog", "vsim", "run", "test", "check", "vdel", "vdir", "clean",
    ];
    if !COMMANDS.contains(&command.as_str()) {
        // Help, the version, or a mistake: clap answers.
        let command = match command.as_str() {
            "-help" | "-version" => format!("-{command}"),
            _ => command,
        };
        let words = ["vdbg".to_string(), command].into_iter().chain(args);
        let answer = <cli::Cli as clap::CommandFactory>::command()
            .try_get_matches_from(words.filter(|w| !w.is_empty()))
            .map(|_| ());
        return match answer {
            Err(e) if !e.use_stderr() => {
                cli::show(&e.render().to_string());
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("{}", e.render().to_string().trim_end().replace("--", "-"));
                ExitCode::from(2)
            }
            Ok(()) => ExitCode::from(2),
        };
    }
    let result = match command.as_str() {
        "vlib" => vlib(&args),
        "vmap" => vmap(&args),
        "vcom" => vcom(&args),
        "vlog" => vlog(&args),
        "vsim" => vsim(&args),
        "run" => run_project(&args),
        "test" => test_project(&args),
        "check" => check_project(&args),
        "vdel" => vdel(&args),
        "vdir" => vdir(&args).map(|list| {
            println!("{list}");
            0
        }),
        _ => cli::parse::<cli::Clean>("clean", &args).and_then(|asked| match asked {
            Some(_) => clean(libraries().into_iter().map(|(_, dir)| dir)),
            None => Ok(0),
        }),
    };
    match result {
        Ok(code) => ExitCode::from(code),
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
    // As ModelSim does: a library made by `vlib <name>` here needs no mapping.
    for entry in std::fs::read_dir(".").into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if entry.path().join(SOURCES).is_file() && libs.iter().all(|(n, _)| *n != name) {
            libs.push((name, entry.path()));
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
    let mut lines: Vec<(String, PathBuf)> = text
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(tag, path)| (tag.to_string(), PathBuf::from(path)))
        .collect();
    // A file compiled again was appended again: its last line counts, at its place.
    let mut seen = std::collections::HashSet::new();
    lines.reverse();
    lines.retain(|(_, p)| seen.insert(p.clone()));
    lines.reverse();
    lines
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
    // One append, never a rewrite: `vcom` runs at the same time (`make -j`) keep all their
    // files, and a run stopped half way loses none of the others.
    // shortcut: the list grows by a line per file compiled; compact it if that ever matters.
    let text: String = (files.iter())
        .map(|p| format!("{tag}\t{}\n", p.display()))
        .collect();
    let list = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(SOURCES));
    list.and_then(|mut f| f.write_all(text.as_bytes()))
        .map_err(|e| format!("cannot write library `{lib}`: {e}"))
}

/// What separates `verilog` and the options of `vlog` in the tag of a source.
const OPTION: char = '\x1f';

/// `vlog [-work <library>] [+incdir+<dir>] [+define+<NAME>[=<value>]] <file>...`: checks Verilog
/// files and adds them to a library, with the options to read them again with.
fn vlog(args: &[String]) -> Result<u8, String> {
    let Some(asked) = cli::parse::<cli::Vlog>("vlog", args)? else {
        return Ok(0);
    };
    let open = |path: &Path| {
        std::fs::canonicalize(path)
            .map_err(|e| format!("vlog: cannot open `{}`: {e}", path.display()))
    };
    let lib = asked.work.to_ascii_lowercase();
    let mut options: Vec<String> = asked
        .define
        .iter()
        .map(|d| format!("+define+{d}"))
        .collect();
    for dir in &asked.incdir {
        // Whatever the directory `vsim` runs in.
        options.push(format!("+incdir+{}", open(Path::new(dir))?.display()));
    }
    let files = wildcards(&asked.files)
        .iter()
        .map(|f| open(f))
        .collect::<Result<Vec<_>, _>>()?;
    let mut errors = 0;
    for path in &files {
        match cg::verilog_check(path, &options) {
            Ok(modules) => modules.iter().for_each(|m| out!("-- Compiling module {m}")),
            Err(found) => {
                found.iter().for_each(|e| out!("** Error: {e}"));
                errors += found.len();
            }
        }
    }
    if errors > 0 {
        out!("** Error: vlog failed with {errors} error(s).");
        return Ok(2);
    }
    let tag: Vec<String> = std::iter::once("verilog".to_string())
        .chain(options)
        .collect();
    record(&lib, &tag.join(&OPTION.to_string()), files)?;
    Ok(0)
}

fn vlib(args: &[String]) -> Result<u8, String> {
    let Some(asked) = cli::parse::<cli::Vlib>("vlib", args)? else {
        return Ok(0);
    };
    let name = &asked.library;
    std::fs::create_dir_all(name).map_err(|e| format!("vlib: cannot create `{name}`: {e}"))?;
    Ok(0)
}

fn vmap(args: &[String]) -> Result<u8, String> {
    let Some(asked) = cli::parse::<cli::Vmap>("vmap", args)? else {
        return Ok(0);
    };
    let (name, path) = (&asked.library, &asked.directory);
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
    Ok(0)
}

/// `vdel -all [-lib <library>]`: deletes a library.
fn vdel(args: &[String]) -> Result<u8, String> {
    let Some(asked) = cli::parse::<cli::Vdel>("vdel", args)? else {
        return Ok(0);
    };
    let lib = asked.lib.as_str();
    if !asked.all {
        // shortcut: a library is a list of sources, so single units cannot be deleted; needs stored units.
        return Err("vdel: only `vdel -all [-lib <library>]` is supported yet".into());
    }
    clean(std::iter::once(library_dir(lib)))
}

/// The design units of the libraries (of one, when named), as `vdir` lists them: library,
/// kind and name.
fn units(only: Option<&str>) -> Result<Vec<[String; 3]>, String> {
    let libs: Vec<(String, PathBuf)> = (libraries().into_iter())
        .filter(|(name, _)| only.is_none_or(|o| o.eq_ignore_ascii_case(name)))
        .collect();
    let (analysis, _) = analyze(&library_files(&[]), |_| false, None)?;
    let mut found = vec![];
    for (lib, dir) in &libs {
        for unit in analysis.units().iter().filter(|u| u.library == *lib) {
            let (kind, of) = match (&unit.kind, &unit.primary) {
                (DeclKind::Entity, _) => ("ENTITY", String::new()),
                (DeclKind::Architecture, Some(of)) => ("ARCHITECTURE", format!(" of {of}")),
                (DeclKind::Package, _) => ("PACKAGE", String::new()),
                (DeclKind::PackageBody, _) => ("PACKAGE BODY", String::new()),
                (DeclKind::Configuration, _) => ("CONFIGURATION", String::new()),
                (DeclKind::Context, _) => ("CONTEXT", String::new()),
                _ => continue,
            };
            found.push([lib.clone(), kind.to_string(), format!("{}{of}", unit.name)]);
        }
        for (tag, path) in source_lines(dir) {
            let mut words = tag.split(OPTION).map(String::from);
            if words.next().as_deref() == Some("verilog") {
                let options: Vec<String> = words.collect();
                let modules = cg::verilog_check(&path, &options).unwrap_or_default();
                found.extend(
                    modules
                        .into_iter()
                        .map(|m| [lib.clone(), "MODULE".into(), m]),
                );
            }
        }
    }
    found.sort();
    found.dedup();
    Ok(found)
}

/// The memory that a `mem` command names, by its path or by the end of it, with its lowest
/// and highest index.
fn memory(arrays: &[rt::Array], name: &str) -> Option<(rt::Array, i64, i64)> {
    let wanted = name.trim_start_matches('/').to_ascii_lowercase();
    let named = |a: &&rt::Array| {
        let have = a.name.trim_start_matches('/').to_ascii_lowercase();
        have == wanted || have.ends_with(&format!("/{wanted}"))
    };
    let a = arrays.iter().find(named)?.clone();
    let last = a.count as i64 - 1;
    Some(match a.down {
        true => (a.clone(), a.left - last, a.left),
        false => (a.clone(), a.left, a.left + last),
    })
}

/// `vdir [-lib <library>]`: the design units, each as `KIND name`, under their library.
fn vdir(args: &[String]) -> Result<String, String> {
    let Some(asked) = cli::parse::<cli::Vdir>("vdir", args)? else {
        return Ok(String::new());
    };
    let units = units(asked.lib.as_deref())?;
    rt::note(rt::Note::Units(units.clone()));
    let mut lines: Vec<String> = vec![];
    for (i, [lib, kind, name]) in units.iter().enumerate() {
        if i == 0 || units[i - 1][0] != *lib {
            lines.push(format!("Library {lib}"));
        }
        lines.push(format!("{kind} {name}"));
    }
    Ok(lines.join("\n"))
}

/// Removes what vdbg wrote in library directories, and the directories it leaves empty.
/// Other files are never touched: a directory may be shared with another tool.
fn clean(dirs: impl Iterator<Item = PathBuf>) -> Result<u8, String> {
    for dir in dirs.filter(|d| d.is_dir()) {
        let list = dir.join(SOURCES);
        if list.exists() {
            std::fs::remove_file(&list)
                .map_err(|e| format!("cannot remove `{}`: {e}", list.display()))?;
        }
        match std::fs::remove_dir(&dir) {
            Ok(()) => out!("-- Removed library {}", dir.display()),
            Err(_) => out!(
                "-- Kept {}: it holds files that vdbg did not write",
                dir.display()
            ),
        }
    }
    Ok(0)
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

/// The design units of a file, last first: what each declares (`entity x`, `architecture a of
/// x`, `package body p`) and where its text is.
fn design_units(text: &str, std: Standard) -> Vec<(String, std::ops::Range<usize>)> {
    use vfl_syntax::SyntaxKind as K;
    let mut units = vec![];
    for unit in parse(text, std).syntax().children() {
        let head = unit.children().find(|c| c.kind() != K::CONTEXT_CLAUSE);
        let words: Vec<String> = head
            .iter()
            .flat_map(|h| h.descendants_with_tokens())
            .filter_map(|e| e.into_token())
            .filter(|t| !t.kind().is_trivia())
            .take_while(|t| t.kind() != K::IS_KW)
            .map(|t| t.text().to_ascii_lowercase())
            .collect();
        if unit.kind() == K::DESIGN_UNIT && !words.is_empty() {
            units.push((words.join(" "), unit.text_range().into()));
        }
    }
    units.reverse();
    units
}

/// The bodies of the packages of ieee that vdbg compiles as it does a design (IEEE's own
/// text, Apache 2.0): see `SOURCED` in the code generator.
const BODIES: [(&str, &[&str], &str); 3] = [
    (
        "math_complex",
        &["math_complex"],
        include_str!("../ieee/math_complex-body.vhdl"),
    ),
    (
        "float_generic_pkg",
        &["float_pkg", "float_generic_pkg"],
        include_str!("../ieee/float_generic_pkg-body.vhdl"),
    ),
    (
        "fixed_generic_pkg",
        &["fixed_pkg", "fixed_generic_pkg"],
        include_str!("../ieee/fixed_generic_pkg-body.vhdl"),
    ),
];

/// The lines of each file that hold the design units `top` needs: those that answer to its
/// name, to a name they write, and so on (an architecture and a package body answer to the
/// name of their entity and package). More than it needs, as any word counts, and never
/// less. None when no entity or configuration here is `top`.
fn needed(
    texts: &[&str],
    units: &[Vec<(String, std::ops::Range<usize>)>],
    top: &str,
) -> Option<Vec<Vec<(usize, usize)>>> {
    let answers_to = |key: &str| {
        let words: Vec<&str> = key.split(' ').collect();
        match words.as_slice() {
            ["architecture", .., entity] => entity.to_string(),
            ["package", "body", name, ..] => name.to_string(),
            [_, name, ..] => name.to_string(),
            _ => String::new(),
        }
    };
    let top = top.to_ascii_lowercase();
    let is_top = |key: &str| {
        key == format!("entity {top}") || key.starts_with(&format!("configuration {top} "))
    };
    if !units.iter().flatten().any(|u| is_top(&u.0)) {
        return None;
    }
    let mut wanted = std::collections::HashSet::from([top.clone()]);
    let mut taken: Vec<Vec<bool>> = units.iter().map(|u| vec![false; u.len()]).collect();
    loop {
        let before = wanted.len();
        for (f, file) in units.iter().enumerate() {
            for (u, (key, range)) in file.iter().enumerate() {
                if !taken[f][u] && wanted.contains(&answers_to(key)) {
                    taken[f][u] = true;
                    let text = texts[f][range.clone()].to_ascii_lowercase();
                    let word = |c: char| c.is_alphanumeric() || c == '_';
                    wanted.extend(text.split(|c| !word(c)).map(str::to_string));
                }
            }
        }
        if wanted.len() == before {
            break;
        }
    }
    let line = |f: usize, at: usize| texts[f][..at].matches('\n').count();
    let lines = |f: usize| {
        let of = |u: usize| (line(f, units[f][u].1.start), line(f, units[f][u].1.end));
        (0..units[f].len())
            .filter(|u| taken[f][*u])
            .map(of)
            .collect()
    };
    Some((0..units.len()).map(lines).collect())
}

/// Analyzes `files`. Counts and prints the errors of the files that `report` accepts and,
/// with a `top`, only those of the design units that it needs: a unit that nothing uses
/// may be out of date, as when a package it uses was compiled again from another file.
fn analyze(
    files: &[(String, Standard, PathBuf)],
    report: impl Fn(&Path) -> bool,
    top: Option<&str>,
) -> Result<(Analysis, usize), String> {
    let mut read: Vec<(Vec<String>, Standard, &PathBuf, String)> = vec![];
    for (lib, std, path) in files {
        // A file compiled into several libraries is one input.
        if let Some(seen) = read.iter_mut().find(|i| i.2 == path) {
            seen.0.push(lib.clone());
            continue;
        }
        let bytes =
            std::fs::read(path).map_err(|e| format!("cannot read `{}`: {e}", path.display()))?;
        let text: String = String::from_utf8(bytes)
            .unwrap_or_else(|e| e.into_bytes().iter().map(|&b| b as char).collect());
        read.push((vec![lib.clone()], *std, path, text));
    }
    // A unit compiled again from another file replaces the first one: the last compilation
    // wins, as in ModelSim. The old text is blanked, which keeps the lines of the file.
    let units: Vec<Vec<(String, std::ops::Range<usize>)>> = read
        .iter()
        .map(|(_, std, _, text)| design_units(text, *std))
        .collect();
    let texts: Vec<&str> = read.iter().map(|r| r.3.as_str()).collect();
    let needed = top.and_then(|top| needed(&texts, &units, top));
    let paths: Vec<PathBuf> = read.iter().map(|r| r.2.clone()).collect();
    // Whether an error at this line (from 0) of this file counts.
    let counts = |path: &Path, line: usize| {
        let file = paths.iter().position(|p| p == path);
        match (&needed, file) {
            (Some(needed), Some(f)) => needed[f].iter().any(|r| r.0 <= line && line <= r.1),
            _ => true,
        }
    };
    for i in 0..read.len() {
        for (key, range) in &units[i] {
            let later = |lib: &String| {
                (i + 1..read.len())
                    .any(|j| read[j].0.contains(lib) && units[j].iter().any(|u| u.0 == *key))
            };
            if read[i].0.iter().all(later) {
                let blank: String = read[i].3[range.clone()]
                    .chars()
                    .map(|c| if c == '\n' { '\n' } else { ' ' })
                    .collect();
                // The units come last first, so a change of length (a character of several
                // bytes becomes one space) moves no range that is still to be used.
                read[i].3.replace_range(range.clone(), &blank);
            }
        }
    }
    let (mut inputs, mut errors): (Vec<FileInput>, _) = (vec![], 0);
    for (libraries, std, path, text) in read {
        let parsed = parse(&text, std);
        if report(path) {
            let lines = vfl_syntax::LineIndex::new(&text);
            let here =
                |e: &&vfl_syntax::SyntaxError| counts(path, lines.line(e.range.start()) as usize);
            for e in parsed.errors().iter().filter(here) {
                out!(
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
            libraries,
        });
    }
    // The packages of ieee that come as VHDL: a design that names one gets its body, unless
    // it compiled its own.
    for (name, words, text) in BODIES {
        let named = |t: &str| {
            words.iter().any(|word| {
                (t.as_bytes().windows(word.len())).any(|w| w.eq_ignore_ascii_case(word.as_bytes()))
            })
        };
        let own = format!("package body {name}");
        if inputs.iter().any(|i| named(&i.text)) && !units.iter().flatten().any(|u| u.0 == own) {
            inputs.push(FileInput {
                path: format!("<vdbg>/ieee/{name}-body.vhdl").into(),
                text: Arc::from(text),
                green: parse(text, Standard::Vhdl2008).green().clone(),
                libraries: vec!["ieee".into()],
            });
        }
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
        codes::INCOMPLETE_CASE,
        codes::DUPLICATE_CHOICE,
        codes::OPEN_INPUT,
    ];
    // What the language does not allow, which vfl checks apart from its analysis.
    let illegal = [
        extra::READ_ONLY_TARGET,
        extra::ASSIGNMENT_KIND,
        extra::MISPLACED_STATEMENT,
        extra::RETURN_VALUE,
        extra::MISSING_BODY,
        extra::ASSOCIATION,
        extra::ATTRIBUTE_SPECIFICATION,
        extra::CONSTRAINT,
        extra::CONFIGURATION,
        extra::CIRCULAR_DEPENDENCY,
        extra::DECLARED_BEFORE,
        extra::STANDARD_FEATURE,
        extra::END_NAME,
        extra::CONFORMANCE,
        extra::TYPE_USE,
        extra::INTERFACE_OBJECT,
        extra::NO_VALUE,
        extra::OTHERS_POSITION,
        extra::ALIAS,
        extra::STATIC_NAME,
    ];
    let mut found: Vec<vfl_sema::Diagnostic> = (analysis.diagnostics().iter())
        .filter(|d| fatal.contains(&d.code))
        .cloned()
        .collect();
    for (f, file) in analysis.files().iter().enumerate() {
        let std = files.iter().find(|i| i.2 == file.path).map(|i| i.1);
        // At the load (`top` is given) the files are those that vcom has checked.
        if let (true, Some(std), None) = (report(&file.path), std, top) {
            let on = |id: &str| illegal.contains(&id);
            // A function without a `return` is legal: it fails when it is called.
            // shortcut: told apart by its message; ask vfl for a code of its own if it changes.
            let legal = |d: &vfl_sema::Diagnostic| d.message.contains("has no `return`");
            let all = analysis.extra_checks(f as vfl_sema::FileId, &on, std);
            found.extend(all.into_iter().filter(|d| !legal(d)));
        }
    }
    found.sort_by_key(|d| (d.file, d.range.start()));
    for d in &found {
        let file = &analysis.files()[d.file as usize];
        let line = file.line_index.line(d.range.start()) as usize;
        if report(&file.path) && counts(&file.path, line) {
            out!(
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

fn vcom(args: &[String]) -> Result<u8, String> {
    let Some(asked) = cli::parse::<cli::Vcom>("vcom", args)? else {
        return Ok(0);
    };
    let lib = asked.work.to_ascii_lowercase();
    let std = match &asked {
        a if a.v2019 => Standard::Vhdl2019,
        a if a.v2008 => Standard::Vhdl2008,
        a if a.v87 || a.v93 || a.v2002 => Standard::Vhdl1993,
        _ => Standard::Vhdl2008,
    };
    let open = |path: &PathBuf| {
        std::fs::canonicalize(path)
            .map_err(|e| format!("vcom: cannot open `{}`: {e}", path.display()))
    };
    let files = wildcards(&asked.files)
        .iter()
        .map(open)
        .collect::<Result<Vec<_>, _>>()?;
    let new: Vec<_> = files
        .iter()
        .map(|p| (lib.clone(), std, p.clone()))
        .collect();
    // Each file is checked against what was compiled before it, as when one command compiles
    // each: a later file may compile a package again that an earlier one used as it was.
    // So the files are cut where one compiles a unit again, and each part is analyzed once.
    let (mut ends, mut seen) = (vec![], std::collections::HashSet::new());
    for (i, path) in files.iter().enumerate() {
        let text = std::fs::read(path).unwrap_or_default();
        let keys = design_units(&String::from_utf8_lossy(&text), std);
        if keys.iter().any(|k| seen.contains(&k.0)) {
            ends.push(i);
            seen.clear();
        }
        seen.extend(keys.into_iter().map(|k| k.0));
    }
    ends.push(files.len());
    let (mut analysis, mut errors, mut start) = (None, 0, 0);
    for end in ends {
        let checked = |p: &Path| files[start..end].iter().any(|f| f == p);
        let (done, found) = analyze(&library_files(&new[..end]), checked, None)?;
        (analysis, errors, start) = (Some(done), errors + found, end);
    }
    let Some(analysis) = analysis else {
        return Ok(0);
    };
    for unit in analysis.units() {
        if files.contains(&analysis.files()[unit.file as usize].path) {
            out!("-- Compiling {} {}", unit.kind.describe(), unit.name);
        }
    }
    if errors > 0 {
        out!("** Error: vcom failed with {errors} error(s).");
        return Ok(2);
    }
    record(&lib, std.as_str(), files)?;
    Ok(0)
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
        "min" => 60_000_000_000_000_000,
        "hr" => 3_600_000_000_000_000_000,
        _ => return None,
    };
    Some((digits.parse::<f64>().ok()? * unit as f64).round() as u64)
}

fn vsim(args: &[String]) -> Result<u8, String> {
    let Some(asked) = cli::parse::<cli::Vsim>("vsim", args)? else {
        return Ok(0);
    };
    #[cfg(feature = "gui")]
    if !asked.console && !asked.batch {
        // The session has a thread of its own: the window keeps the main one.
        let asked = asked.clone();
        let session = move |commands: mpsc::Receiver<String>| {
            let mut session = Session {
                // A window is for debugging: breakpoints work at any time.
                debug: true,
                window: true,
                ..Session::default()
            };
            let scripts = session.vsim(asked).unwrap_or_else(|e| {
                out!("# ** Error: {e}");
                vec![]
            });
            let code = session.interact(&scripts, |_| commands.recv().ok());
            // The window waits for this when it is closed.
            session.save_waves();
            code
        };
        match gui::run(session) {
            Ok(code) => return Ok(code),
            Err(e) => println!("# No window ({e}): running as with -c."),
        }
    }
    out!("# vsim {}", args.join(" "));
    let mut session = Session::default();
    let scripts = session.vsim(asked)?;
    let code = session.interact(&scripts, console);
    session.save_waves();
    Ok(code)
}

/// A line of the standard input, after a prompt at a terminal.
fn console(pending: bool) -> Option<String> {
    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        print!("{}", if pending { "> " } else { "VSIM> " });
        let _ = std::io::stdout().flush();
    }
    let mut line = String::new();
    (stdin.lock().read_line(&mut line).unwrap_or(0) > 0).then_some(line)
}

fn say(text: &str) {
    text.lines().for_each(|line| out!("# {line}"));
}

/// The commands of ModelSim that are accepted and do nothing: every signal is logged and in
/// the waveform file already, and there is no window yet.
const IGNORED: [&str; 18] = [
    "vcd",
    "log",
    "nolog",
    "add",
    "transcript",
    "view",
    "noview",
    "configure",
    "update",
    "wave",
    "delete",
    // The script goes on after a break or an error as it is.
    "resume",
    "abort",
    // What a `wave.do` saved by ModelSim has around its `add wave` lines.
    "TreeUpdate",
    "SetDefaultTree",
    "WaveActivateNextPane",
    "WaveCollapseAll",
    "WaveExpandAll",
];

/// The commands of ModelSim that are known and not there yet: a warning, and the script goes on.
const MISSING: [&str; 4] = ["checkpoint", "restore", "coverage", "property"];

/// Saves waveforms, and says so when the recording had to stop before the end of the run:
/// the file is then good, and short.
fn save_store(store: &wave::Store, file: &str) -> std::io::Result<()> {
    store.save(Path::new(file))?;
    if let Some(why) = store.failed() {
        let dir = std::env::temp_dir();
        say(&format!(
            "** Warning: {file} does not hold the whole run: recording in {} stopped ({why})",
            dir.display()
        ));
    }
    Ok(())
}

/// The files named, where `*.vhd` is every file of that name: a script has no shell to
/// expand it, and ModelSim does it itself.
fn wildcards(files: &[PathBuf]) -> Vec<PathBuf> {
    let all = |f: &PathBuf| tcl::files(&f.to_string_lossy());
    files.iter().flat_map(all).map(PathBuf::from).collect()
}

/// What a `-do` runs: a file is done as `do <file>`, so that it knows its own name
/// (`info script`); anything else is commands.
fn do_script(given: &String) -> String {
    match Path::new(&tcl::home(given)).is_file() {
        true => format!("do {{{given}}}"),
        false => given.clone(),
    }
}

/// A command for the wave view of the window; nothing without a window.
fn window(command: String) {
    rt::note(rt::Note::Wave(format!("!{command}")));
}

/// The time that a word of a script is, `100ns` or `100 ns` in braces, in fs.
fn script_time(word: &str) -> Option<u64> {
    parse_time(&word.split_whitespace().collect::<Vec<_>>())
}

/// The files of a design as vfl-doc models them: what its diagrams are drawn from.
// shortcut: a Verilog file counts as of library `work`, right until `vlog -work` designs
// are looked at this way.
fn documented(
    files: &[(String, Standard, PathBuf)],
    verilog: &[(PathBuf, Vec<String>)],
) -> vfl_doc::model::Design {
    let read = files.iter().filter_map(|(library, std, path)| {
        let text = String::from_utf8_lossy(&std::fs::read(path).ok()?).into_owned();
        let root = parse(&text, *std).syntax();
        Some((root, text, path.display().to_string(), library.clone()))
    });
    let read: Vec<_> = read.collect();
    let inputs: Vec<vfl_doc::model::FileInput> = read
        .iter()
        .map(|(root, text, path, library)| vfl_doc::model::FileInput {
            root,
            text,
            path: path.clone(),
            library: library.clone(),
        })
        .collect();
    let config = vfl_config::DocConfig::default();
    // Each Verilog file as vfl reads it, with the directories and macros `vlog` was given.
    let modules = verilog.iter().filter_map(|(path, options)| {
        let text = String::from_utf8_lossy(&std::fs::read(path).ok()?).into_owned();
        let mut config = vfl_config::Config::default();
        config.verilog.mode = vfl_config::VerilogMode::Full;
        for o in options {
            if let Some(d) = o.strip_prefix("+incdir+") {
                (config.verilog.include_dirs).extend(d.split('+').map(String::from));
            } else if let Some(d) = o.strip_prefix("+define+") {
                config
                    .verilog
                    .defines
                    .extend(d.split('+').map(String::from));
            } else if let Some(f) = o.strip_prefix(cg::DEFINE_FILE) {
                config.verilog.define_files.push(f.to_string());
            }
        }
        let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("v");
        let standard = config.verilog.standard_for_extension(extension);
        let standard = standard.unwrap_or(config.verilog.standard);
        let encoding = vfl_project::Encoding::Utf8;
        let root = Path::new(".");
        Some(vfl_project::VerilogFile::new(
            path.clone(),
            text,
            encoding,
            &config,
            root,
            standard,
        ))
    });
    let modules: Vec<_> = modules.collect();
    let modules: Vec<_> = (modules.iter())
        .map(|file| (file, file.path.display().to_string(), "work"))
        .collect();
    let verilog = vfl_doc::verilog_units(&modules, &config);
    vfl_doc::model::build(&inputs, verilog, &config, String::new())
}

/// The entity and the architecture of a scope (`/top/u1/u2`) in the model of vfl-doc:
/// from the top, down the instance of each name. A name of a generate or a block
/// statement stays in the architecture it is in.
fn scope_unit(design: &vfl_doc::model::Design, scope: &str) -> Option<(usize, usize)> {
    let key = vfl_syntax::identifier_key;
    let mut names = scope.split('/').filter(|name| !name.is_empty());
    let mut entity = *design.by_name.get(&key(names.next()?))?.first()?;
    // The architecture analyzed last, as an instance without a name for it binds.
    let mut arch = design.entities[entity].architectures.len().checked_sub(1)?;
    for name in names {
        // `gen(3)`: the generate statement `gen`.
        let name = key(name.split('(').next().unwrap_or(name));
        let e = &design.entities[entity];
        let instances = &e.architectures[arch].instances;
        match instances.iter().find(|i| key(&i.label) == name) {
            Some(instance) => {
                entity = vfl_doc::hierarchy::resolve(design, instance, &e.library)?;
                let named = instance.architecture.as_deref().map(key);
                let architectures = &design.entities[entity].architectures;
                arch = match named {
                    Some(named) => architectures.iter().position(|a| key(&a.name) == named)?,
                    None => architectures.len().checked_sub(1)?,
                };
            }
            None if (instances.iter()).any(|i| i.scope.iter().any(|s| key(s) == name)) => {}
            None => return None,
        }
    }
    Some((entity, arch))
}

/// Runs `work` on the kernel on a thread of its own, which may wait at a breakpoint or stop
/// for good at a fatal error (`Kernel::end`). Gives where that thread tells why it gave the
/// hand back, and what lets it go on.
fn on_thread(
    k: &mut rt::Kernel,
    work: impl FnOnce(&mut rt::Kernel) -> bool + Send + 'static,
) -> (mpsc::Receiver<rt::Stop>, mpsc::Sender<()>) {
    let (stopped, here) = mpsc::channel();
    let (go, there) = mpsc::channel();
    k.gate = Some((stopped.clone(), there));
    struct Sent(*mut rt::Kernel);
    // SAFETY: the kernel is boxed, and the session touches it only while that thread waits
    // at a breakpoint or is done.
    unsafe impl Send for Sent {}
    let kernel = Sent(k);
    let run = move || {
        let kernel = kernel;
        // SAFETY: as above.
        let paused = work(unsafe { &mut *kernel.0 });
        let _ = stopped.send(rt::Stop::Done(paused));
    };
    let thread = std::thread::Builder::new().stack_size(64 << 20);
    thread.spawn(run).expect("a thread for the simulation");
    (here, go)
}

/// A session of the simulator: the design that is loaded, if any, and the Tcl commands
/// that drive it.
#[derive(Default)]
struct Session {
    design: Option<cg::Design>,
    /// What `onerror` gave: what to do when a command of a script fails.
    on_error: String,
    /// `vsim -wlf <file>`: where the waveforms go when the design is left.
    wlf: Option<String>,
    /// `vsim -view <file>`: the waveforms that are looked at without a design.
    viewed: Option<std::sync::Arc<wave::Store>>,
    /// What `onbreak` gave: what to do when a run stops at a breakpoint.
    on_break: String,
    /// `onfinish exit`: the session ends when the simulation does.
    exit_at_end: bool,
    /// What `radix` gave: how `examine` and the window show values without a radix of their own.
    radix: String,
    /// A script was given up after an error: the process ends with 1.
    failed: bool,
    /// "End time" was printed.
    ended: bool,
    /// What `puts -nonewline` has written of a line that is not ended yet.
    open: String,
    whens: Vec<When>,
    /// While `run` waits at a breakpoint, on a thread of its own: where that thread tells
    /// why it gave the hand back, and what lets it go on.
    worker: Option<(mpsc::Receiver<rt::Stop>, mpsc::Sender<()>)>,
    /// The transcript goes to a window, which shows the waveforms of each design.
    window: bool,
    /// Designs are loaded for debugging: `vsim -debug`, or `bp` or `step` was used.
    debug: bool,
    /// The design as vfl-doc models it, read when the window first draws a scope.
    doc: Option<vfl_doc::model::Design>,
    /// What the design was loaded from.
    #[allow(clippy::type_complexity)]
    loaded: Option<(
        (
            Vec<(String, Standard, PathBuf)>,
            Vec<(PathBuf, Vec<String>)>,
            String,
            Vec<(String, String)>,
        ),
        Vec<String>,
    )>,
    /// `stop` was called: `run` gives up.
    stop: bool,
    running: bool,
}

/// `when [-label <label>] {condition} {commands}`.
struct When {
    label: String,
    condition: String,
    commands: String,
    /// The condition held when it was last looked at: the commands run when it becomes true.
    was: bool,
    /// The values of its signals then, in the order of the condition.
    last: Vec<Vec<u8>>,
}

impl When {
    /// Whether the condition holds now, and whether it names an event (`clk'event`, or a
    /// signal alone, for any change), which is true once per change.
    /// shortcut: `signal`, `signal'event`, `signal = value`, `signal /= value`, joined by
    /// `and` and `or`, no parentheses; upgrade when a script needs more.
    fn holds(&mut self, k: &mut rt::Kernel) -> Result<(bool, bool), String> {
        let text = self.condition.replace("/=", " ! ").replace("!=", " ! ");
        let text = text.replace("==", "=").replace('=', " = ");
        let words: Vec<&str> = text.split_whitespace().collect();
        let is = |w: &&str, a: &str, b: &str| w.eq_ignore_ascii_case(a) || *w == b;
        let (mut any, mut event, mut n) = (false, false, 0);
        for all in words.split(|w| is(w, "or", "||")) {
            let mut every = true;
            // Every term is read, so that `last` keeps its order.
            for term in all.split(|w| is(w, "and", "&&")) {
                let lower = term
                    .first()
                    .ok_or("when: a signal is missing")?
                    .to_lowercase();
                let name = lower.strip_suffix("'event").unwrap_or(&lower);
                let Some(probe) = k.probe(name).cloned() else {
                    return Err(format!("when: no signal `{name}`"));
                };
                k.watch(probe.net);
                let now = k.bytes(&probe);
                if self.last.len() == n {
                    self.last.push(now.clone());
                }
                let changed = std::mem::replace(&mut self.last[n], now.clone()) != now;
                n += 1;
                every &= match term {
                    [_] => {
                        event = true;
                        changed
                    }
                    [_, op @ ("=" | "!"), value] => {
                        let value = value.trim_matches(|c| c == '\'' || c == '"');
                        let value = k.parse(&probe, value).map_err(|e| format!("when: {e}"))?;
                        (value == now) == (*op == "=")
                    }
                    _ => return Err(format!("when: cannot read `{}`", term.join(" "))),
                };
            }
            any |= every;
        }
        Ok((any, event))
    }
}

impl Session {
    /// Lets go of the design.
    fn unload(&mut self) {
        self.doc = None;
        self.save_waves();
        self.whens.clear();
        match self.worker.take() {
            // shortcut: a run that waits at a breakpoint is left there, with its design, for
            // ever: its thread is in the compiled code; unwind it if designs get reloaded
            // often from one session.
            Some(worker) => std::mem::forget((worker, self.design.take())),
            None => self.design = None,
        }
    }

    /// `vsim -wlf <file>`: writes the waveforms there, at the latest when the session ends.
    fn save_waves(&mut self) {
        let store = self.design.as_ref().and_then(|d| d.k.waves.as_ref());
        if let (Some(store), Some(file)) = (store, &self.wlf)
            && let Err(e) = save_store(store, file)
        {
            say(&format!("** Error: waveforms not saved: {file}: {e}"));
        }
    }

    /// Runs the kernel until it gives the hand back: at `until`, the end, a signal of a
    /// `when`, or a breakpoint. At a breakpoint, goes on from there.
    fn simulate(&mut self, until: Option<u64>) -> rt::Stop {
        let Some(design) = &mut self.design else {
            return rt::Stop::Done(false);
        };
        let k = &mut design.k;
        match &self.worker {
            Some((_, go)) => {
                k.until = until;
                let _ = go.send(());
            }
            None if !k.is_armed() && !self.window => return rt::Stop::Done(k.run(until)),
            // A breakpoint stops in the middle of a process, and the script goes on from
            // the `run` command: the kernel runs on a thread of its own, which waits there.
            // So does every run of the window, where a fatal error stops that thread for good.
            None => self.worker = Some(on_thread(k, move |k| k.run(until))),
        }
        let stop = self.worker.as_ref().map(|(stopped, _)| stopped.recv());
        let stop = stop.and_then(Result::ok).unwrap_or(rt::Stop::Done(false));
        if let rt::Stop::Done(_) = stop {
            self.worker = None;
        }
        stop
    }

    /// `vsim [options] [top]`: loads the design of `top`. Gives the scripts of `-do`.
    fn vsim(&mut self, asked: cli::Vsim) -> Result<Vec<String>, String> {
        let console = asked.console || asked.batch;
        let scripts: Vec<String> = asked.scripts.iter().map(do_script).collect();
        // What gives breakpoints in Questa, and a name of our own.
        self.debug |=
            asked.debug || asked.novopt || asked.voptargs.iter().any(|o| o.contains("+acc"));
        let generics =
            cli::generics(&asked.generics, &asked.forced).map_err(|e| format!("vsim: {e}"))?;
        let (top, plusargs) = (asked.top, asked.plusargs);
        self.wlf = asked.wlf.or(self.wlf.take());
        if let Some(file) = asked.view {
            let store = wave::Store::open(Path::new(&file))
                .map_err(|e| format!("vsim: cannot open `{file}`: {e}"))?;
            self.unload();
            self.viewed = Some(store.clone());
            rt::note(rt::Note::Loaded(store, vec![]));
            return Ok(scripts);
        }
        if !console && !self.window && self.design.is_none() && !cfg!(feature = "gui") {
            out!("# Built without the window: running as with -c.");
        }
        // Without a top, the script loads one: `vsim -c -do "vcom a.vhd; vsim tb; run -all"`.
        let Some(top) = top else { return Ok(scripts) };
        let is_verilog = |(tag, path): (String, PathBuf)| {
            let mut words = tag.split(OPTION).map(String::from);
            (words.next().as_deref() == Some("verilog")).then(|| (path, words.collect()))
        };
        let verilog: Vec<(PathBuf, Vec<String>)> = libraries()
            .iter()
            .flat_map(|(_, dir)| source_lines(dir))
            .filter_map(is_verilog)
            .collect();
        // `work.tb`, as ModelSim takes it.
        self.load(&library_files(&[]), &verilog, &top, &generics, &plusargs)?;
        out!("# Loading {}", top.rsplit('.').next().unwrap_or(&top));
        Ok(scripts)
    }

    /// Elaborates `top` from `files`: the design that the commands then run.
    fn load(
        &mut self,
        files: &[(String, Standard, PathBuf)],
        verilog: &[(PathBuf, Vec<String>)],
        top: &str,
        generics: &[(String, String)],
        plusargs: &[String],
    ) -> Result<(), String> {
        // With Verilog, what an entity needs is not all in the text of VHDL.
        // `lib.top`: the code generator takes the unit of that library.
        let bare = top.rsplit('.').next().unwrap_or(top);
        let (analysis, errors) = analyze(files, |_| true, verilog.is_empty().then_some(bare))?;
        if errors > 0 {
            return Err("vsim: the design has errors".into());
        }
        let mut design = cg::build(&analysis, verilog, top, generics, plusargs, self.debug)
            .map_err(|e| format!("(vsim) {e}"))?;
        // In the window, elaboration too runs where an error stops a thread, not the window.
        if self.window {
            let (stopped, _go) = on_thread(&mut design.k, |k| {
                k.init();
                true
            });
            // A fatal error gives `Done(false)`, and its thread never ends.
            if !matches!(stopped.recv(), Ok(rt::Stop::Done(true))) {
                return Err("vsim: Error loading design".into());
            }
        }
        self.unload();
        (self.design, self.ended) = (Some(design), false);
        let record = self.window || self.wlf.is_some();
        if let (true, Some(design)) = (record, &mut self.design) {
            // Every signal is recorded: none is missing when it turns out to matter.
            let waves = std::env::temp_dir().join(format!("vdbg-{}.waves", std::process::id()));
            design.k.wlf = self.wlf.as_ref().map(PathBuf::from);
            match design.k.log(&waves) {
                Ok(store) => {
                    rt::note(rt::Note::Loaded(store, design.k.sources()));
                    let names = design.k.arrays.iter().map(|a| a.name.clone());
                    rt::note(rt::Note::Memories(names.collect()));
                }
                Err(e) => out!("# ** Warning: no waveforms: {e}"),
            }
        }
        // The first `bp` or `step` loads it again, for debugging.
        let generics = generics.to_vec();
        let args = (files.to_vec(), verilog.to_vec(), top.to_string(), generics);
        self.loaded = Some((args, plusargs.to_vec()));
        Ok(())
    }

    /// Before `bp` and `step`: the design must stop at breakpoints, which costs speed, so
    /// it is loaded that way only when asked, or here, when nothing has happened yet.
    fn debuggable(&mut self) -> Result<(), String> {
        match &self.design {
            None => return Err("no design is loaded, use `vsim <top>` first".into()),
            Some(design) if design.k.debug => return Ok(()),
            Some(design) if !design.k.pristine() || !self.whens.is_empty() => {
                return Err(
                    "the design was loaded for speed, without breakpoints: load it \
                    with `vsim -debug`, or set the first breakpoint before the first `run`, \
                    `force`, `when` and `vcd file`"
                        .into(),
                );
            }
            _ => {}
        }
        let ((files, verilog, top, generics), plusargs) = self.loaded.clone().unwrap();
        self.debug = true;
        self.load(&files, &verilog, &top, &generics, &plusargs)
    }

    /// Runs the scripts, then the commands that `read` gives, a line at a time (it is told
    /// whether the line goes on with a command): the code of the process.
    fn interact(&mut self, scripts: &[String], read: impl Fn(bool) -> Option<String>) -> u8 {
        let mut tcl = tcl::Interp::default();
        let mut pending = String::new();
        let mut scripts = scripts.iter();
        loop {
            let viewed = self.viewed.as_ref().map_or(0, |store| store.now());
            rt::note(rt::Note::Idle(
                self.design.as_ref().map_or(viewed, |d| d.k.now),
            ));
            match scripts.next() {
                Some(script) => pending = script.clone(),
                None => {
                    let Some(line) = read(!pending.is_empty()) else {
                        return self.failed as u8;
                    };
                    pending.push_str(&line);
                    // A command may span lines: until its braces are closed.
                    if !tcl::complete(&pending) {
                        continue;
                    }
                }
            }
            rt::STOP.store(false, std::sync::atomic::Ordering::Relaxed);
            // Also a script the window did not send (`-do`): it shows the run going on.
            rt::note(rt::Note::Busy);
            if let Some(code) = self.script(&mut tcl, &std::mem::take(&mut pending)) {
                return code;
            }
        }
    }

    /// Sets `$now`: the time of the simulation, in ns.
    fn now(&self, tcl: &mut tcl::Interp) {
        let fs = self.design.as_ref().map_or(0, |d| d.k.now);
        tcl.set("now", &(fs as f64 / rt::FS_PER_NS as f64).to_string());
    }

    /// Runs a script: the code of the process if the script ends it.
    fn script(&mut self, tcl: &mut tcl::Interp, text: &str) -> Option<u8> {
        self.now(tcl);
        let done = match tcl.eval_top(self, text) {
            Err(tcl::Flow::Error(message)) => {
                say(&format!("** Error: {message}"));
                self.failed = true;
                // `onerror {quit -code 1}`: what the script asked for in that case.
                let handler = self.on_error.clone();
                tcl.eval_top(self, &handler)
            }
            done => done,
        };
        match done {
            Err(tcl::Flow::Exit(code)) => Some(code),
            _ => None,
        }
    }
}

impl tcl::Host for Session {
    fn put(&mut self, text: &str) {
        // The transcript is written line by line.
        self.open.push_str(text);
        while let Some((line, rest)) = self.open.split_once('\n') {
            out!("# {line}");
            self.open = rest.to_string();
        }
    }

    fn failed(&mut self, message: &str) -> bool {
        let resume = self.on_error.split_whitespace().any(|w| w == "resume");
        if resume {
            say(&format!("** Error: {message}"));
        }
        resume
    }

    fn command(&mut self, tcl: &mut tcl::Interp, name: &str, args: &[String]) -> Option<tcl::Res> {
        let words: Vec<&str> = args.iter().map(String::as_str).collect();
        let fail = |message: String| Some(Err(tcl::Flow::Error(message)));
        let no_design = || {
            fail(format!(
                "{name}: no design is loaded, use `vsim <top>` first"
            ))
        };
        match (name, words.as_slice()) {
            ("run", time) => {
                let Some(design) = &mut self.design else {
                    return no_design();
                };
                if self.running {
                    return fail("run: the simulation is running".into());
                }
                let now = design.k.now;
                let until = match time {
                    [] => Some(now + 100 * rt::FS_PER_NS),
                    ["-all" | "-a"] => None,
                    // After a breakpoint: to where the run was going.
                    ["-continue"] if self.worker.is_some() => design.k.until,
                    ["-continue"] => None,
                    time => match parse_time(time) {
                        Some(t) => Some(now + t),
                        None => return fail(format!("run: invalid time `{}`", time.join(" "))),
                    },
                };
                (self.running, self.stop) = (true, false);
                let mut broke = false;
                // The run pauses each time a signal of a `when` changes.
                while self.design.is_some() {
                    match self.simulate(until) {
                        rt::Stop::Break(loc) => {
                            let k = &self.design.as_ref().unwrap().k;
                            let (process, at) = k.whereabouts(loc);
                            rt::note(rt::Note::Break(at.to_string()));
                            rt::note(rt::Note::Stopped(k.stack(), k.locals_now()));
                            let (file, line) = at.rsplit_once('(').unwrap_or((at, ""));
                            let line = line.trim_end_matches(')');
                            say(&format!("Break in Process {process} at {file} line {line}"));
                            broke = true;
                            break;
                        }
                        rt::Stop::Done(false) => break,
                        rt::Stop::Done(true) => {}
                    }
                    self.now(tcl);
                    for i in 0..self.whens.len() {
                        let (Some(when), Some(design)) = (self.whens.get_mut(i), &mut self.design)
                        else {
                            break;
                        };
                        let (holds, event) = when.holds(&mut design.k).unwrap_or_default();
                        let fire = holds && (event || !when.was);
                        when.was = holds;
                        if fire {
                            let commands = when.commands.clone();
                            match tcl.eval(self, &commands) {
                                Err(tcl::Flow::Error(e)) => say(&format!("** Error: when: {e}")),
                                Err(tcl::Flow::Exit(code)) => {
                                    return Some(Err(tcl::Flow::Exit(code)));
                                }
                                _ => {}
                            }
                        }
                    }
                    if self.stop || rt::STOP.swap(false, std::sync::atomic::Ordering::Relaxed) {
                        say("Simulation stop requested.");
                        break;
                    }
                }
                self.running = false;
                if let Some(design) = &self.design {
                    let k = &design.k;
                    if k.finished && !self.ended {
                        self.ended = true;
                        out!("# End time: {}  Errors: {}", rt::fmt_time(k.now), k.errors);
                        if self.exit_at_end {
                            return Some(Err(tcl::Flow::Exit(0)));
                        }
                    }
                }
                self.now(tcl);
                if broke && !self.on_break.is_empty() {
                    let handler = self.on_break.clone();
                    return Some(tcl.eval(self, &handler).map(|_| String::new()));
                }
            }
            ("stop", _) => self.stop = true,
            // `restart [-f]`: the design again from time 0, with its breakpoints and `when`s.
            ("restart", _) => {
                let (Some(design), Some(loaded)) = (&self.design, self.loaded.clone()) else {
                    return no_design();
                };
                let breaks: Vec<String> = design.k.breaks().into_iter().map(String::from).collect();
                let whens = std::mem::take(&mut self.whens);
                let ((files, verilog, top, generics), plusargs) = loaded;
                if let Err(e) = self.load(&files, &verilog, &top, &generics, &plusargs) {
                    return fail(e);
                }
                self.whens = whens;
                if let Some(design) = &mut self.design {
                    // Looking at a condition watches its signals in the new kernel.
                    for when in &mut self.whens {
                        when.was = when.holds(&mut design.k).is_ok_and(|(holds, _)| holds);
                    }
                    for (file, line) in breaks.iter().filter_map(|at| at.rsplit_once('(')) {
                        design.k.set_break(file, line.trim_end_matches(')'), true);
                    }
                    rt::note(rt::Note::Breaks(breaks));
                }
                self.now(tcl);
            }
            // `add list` too: the List tab of the window shows the signals of the wave view.
            ("add", ["wave" | "list", signals @ ..]) => {
                // As `wave.do` files written by ModelSim have them: `-radix <r>` or `-hex` and
                // the like hold for the signals after them; other options are skipped,
                // with their value.
                let (mut radix, mut words) = ("", signals.iter());
                let (mut curve, mut color) = (false, String::new());
                // The signals after `-group <name>` go into that group.
                let mut place = String::new();
                while let Some(&word) = words.next() {
                    match word.trim_start_matches('-') {
                        _ if !word.starts_with('-') && radix.is_empty() => {
                            let analog = if curve { "-analog " } else { "" };
                            let analog = format!("{analog}{color}");
                            rt::note(rt::Note::Wave(format!("{place}{analog}{word}")))
                        }
                        _ if !word.starts_with('-') => {
                            let radix = if radix.starts_with("hex") {
                                "hex"
                            } else {
                                radix
                            };
                            let analog = if curve { "-analog " } else { "" };
                            let analog = format!("{analog}{color}");
                            rt::note(rt::Note::Wave(format!(
                                "{place}{analog}-radix {radix} {word}"
                            )))
                        }
                        "radix" => radix = words.next().copied().unwrap_or(""),
                        // `-format analog-step` and the like: drawn as a curve.
                        "format" => {
                            let format = words.next().copied().unwrap_or("");
                            curve = format.to_ascii_lowercase().starts_with("analog");
                        }
                        // As the window writes it in its setup file.
                        "analog" => curve = true,
                        "hex" | "hexadecimal" | "binary" | "octal" | "decimal" | "unsigned"
                        | "symbolic" => radix = &word[1..],
                        "divider" | "group" => {
                            let title = words.next().copied().unwrap_or("");
                            rt::note(rt::Note::Wave(format!("-divider {title}")));
                            if word == "-group" {
                                place = format!("-in {{{title}}} ");
                            }
                        }
                        // A name of two words (`{Orange Red}`) as one.
                        "color" => {
                            let name = words.next().copied().unwrap_or("").replace(' ', "");
                            color = format!("-color {name} ");
                        }
                        "label" | "height" | "position" | "itemcolor" | "expand" => {
                            _ = words.next()
                        }
                        _ => {}
                    }
                }
            }
            // The next statement, then stops as at a breakpoint.
            ("step", _) => {
                if let Err(e) = self.debuggable() {
                    return fail(format!("step: {e}"));
                }
                let Some(design) = &mut self.design else {
                    return no_design();
                };
                match args {
                    [] => design.k.step(),
                    [over] if over == "-over" => design.k.step_over(),
                    _ => return fail("step: expected nothing or -over".to_string()),
                }
                return self.command(tcl, "run", &["-continue".to_string()]);
            }
            // `tb`: the calls that lead to the statement where the run stopped.
            ("tb", []) => {
                let Some(design) = &self.design else {
                    return no_design();
                };
                for (i, entry) in design.k.stack().iter().enumerate() {
                    say(&format!("{i}: {entry}"));
                }
            }
            ("bp", []) => {
                let breaks = self.design.iter().flat_map(|d| d.k.breaks());
                breaks.for_each(|at| say(&format!("bp {}", at.replace('(', " ").replace(')', ""))));
            }
            // `bp <file> <line>` sets a breakpoint, `bd <file> <line>` removes it.
            ("bp" | "bd", [file, line]) => {
                if let Err(e) = self.debuggable() {
                    return fail(format!("{name}: {e}"));
                }
                let Some(design) = &mut self.design else {
                    return no_design();
                };
                if design.k.set_break(file, line, name == "bp") == 0 {
                    return fail(format!("{name}: no statement at line {line} of `{file}`"));
                }
                let breaks = design.k.breaks().into_iter().map(String::from);
                rt::note(rt::Note::Breaks(breaks.collect()));
            }
            // `when [-label <label>] {condition} {commands}`; alone, lists them.
            ("when", []) => {
                for when in &self.whens {
                    say(&format!(
                        "when -label {{{}}} {{{}}} {{{}}}",
                        when.label, when.condition, when.commands
                    ));
                }
            }
            ("when", [options @ .., condition, commands]) => {
                let Some(design) = &mut self.design else {
                    return no_design();
                };
                let label = match options {
                    [] => String::new(),
                    ["-label", label] => label.to_string(),
                    _ => return fail("usage: when [-label <label>] {condition} {commands}".into()),
                };
                let mut when = When {
                    label,
                    condition: condition.to_string(),
                    commands: commands.to_string(),
                    was: false,
                    last: vec![],
                };
                match when.holds(&mut design.k) {
                    Ok((holds, _)) => when.was = holds,
                    Err(e) => return fail(e),
                }
                self.whens
                    .retain(|w| w.label.is_empty() || w.label != when.label);
                self.whens.push(when);
            }
            ("nowhen", labels) => self.whens.retain(|w| {
                !labels.is_empty() && !labels.contains(&"*") && !labels.contains(&w.label.as_str())
            }),
            // `quit -sim` ends the simulation, not the session.
            ("quit" | "exit", rest) if rest.contains(&"-sim") => self.unload(),
            ("quit" | "exit", rest) => {
                let code = (rest.iter().position(|w| *w == "-code"))
                    .map_or(rest.first(), |i| rest.get(i + 1))
                    .and_then(|code| code.parse::<u8>().ok());
                return Some(Err(tcl::Flow::Exit(code.unwrap_or(0))));
            }
            ("vcd", ["file", path]) => {
                let Some(design) = &mut self.design else {
                    return no_design();
                };
                if let Err(e) = design.k.open_vcd(path) {
                    return fail(format!("vcd file: {e}"));
                }
            }
            ("echo", text) => say(&text.join(" ")),
            // `drivers <signal>...` and `readers <signal>...`: the processes that assign a
            // signal, or that wait on it, each with the place where it is written.
            (command @ ("drivers" | "readers"), names) => {
                let Some(design) = &self.design else {
                    return no_design();
                };
                let drivers = command == "drivers";
                for name in names {
                    let Some(p) = design.k.probe(name) else {
                        return fail(format!("{command}: no signal `{name}`"));
                    };
                    let (found, title, each) = match drivers {
                        true => (
                            design.k.drivers_of(p.net, p.off, p.len),
                            "Drivers",
                            "Driver",
                        ),
                        false => (
                            design.k.readers_of(p.net, p.off, p.len),
                            "Readers",
                            "Process",
                        ),
                    };
                    say(&format!("{title} for {}:", p.name));
                    for (path, place) in &found {
                        say(format!("   {each} {path} {place}").trim_end());
                    }
                    if found.is_empty() {
                        say(&format!("   No {}.", title.to_lowercase()));
                    }
                }
            }
            // `examine [-hex | -radix hex ...] <signal>...`: the values now.
            ("examine" | "exa", _) => {
                let Some(design) = &mut self.design else {
                    return no_design();
                };
                let default = match self.radix.as_str() {
                    "" => "symbolic",
                    radix => radix,
                };
                let (mut radix, mut values) = (default, vec![]);
                let mut words = words.iter();
                while let Some(word) = words.next() {
                    match word.trim_start_matches('-') {
                        _ if !word.starts_with('-') => {
                            // A signal, a variable of a process, or a memory (all of it, or
                            // one element as `mem(3)` or `mem[3]`).
                            if let Some(probe) = design.k.probe(word).cloned() {
                                values.push(design.k.examine(&probe, radix));
                            } else if let Some(var) = design.k.var(word).cloned() {
                                values.push(design.k.examine_var(&var, radix));
                            } else if let Some(text) = design.k.examine_array(word, radix) {
                                values.push(text);
                            } else if let Some(text) = design.k.examine_group(word, radix) {
                                values.push(text);
                            } else {
                                return fail(format!("examine: no signal or variable `{word}`"));
                            }
                        }
                        "radix" => radix = words.next().copied().unwrap_or("symbolic"),
                        "time" | "delta" | "name" | "expr" => _ = words.next(),
                        "hex" | "hexadecimal" => radix = "hex",
                        "bin" | "binary" => radix = "binary",
                        "oct" | "octal" => radix = "octal",
                        "dec" | "decimal" => radix = "decimal",
                        "unsigned" => radix = "unsigned",
                        _ => radix = "symbolic",
                    }
                    if radix == "hexadecimal" {
                        radix = "hex";
                    }
                }
                return Some(Ok(values.join(" ")));
            }
            // `force [-freeze | -deposit] <signal> <value> [<time>] [, <value> <time>]...
            // [-repeat <time>] [-cancel <time>]`.
            ("force", _) => {
                let Some(design) = &mut self.design else {
                    return no_design();
                };
                let k = &mut design.k;
                let (mut deposit, mut period, mut cancel) = (false, 0, None);
                let (mut signal, mut steps) = (None, Vec::<(&str, u64)>::new());
                let mut step: Vec<&str> = vec![];
                // A comma ends a value and its time, with or without spaces around it.
                let spaced = words.join(" ").replace(',', " , ");
                let mut words = spaced.split_whitespace().chain([","]).peekable();
                // The time after an option, with its unit when it is a word of its own.
                let after = |words: &mut std::iter::Peekable<_>| -> Result<u64, String> {
                    let number: Option<&str> = words.next();
                    let unit = words.next_if(|w: &&str| parse_time(&["1", w]).is_some());
                    let words: Vec<&str> = number.into_iter().chain(unit).collect();
                    parse_time(&words).ok_or(format!("force: invalid time `{}`", words.join(" ")))
                };
                let time = |text: Option<&str>, unit: &str| {
                    let words: Vec<&str> = text.into_iter().chain([unit]).collect();
                    parse_time(&words).ok_or(format!("force: invalid time `{}`", words.concat()))
                };
                while let Some(word) = words.next() {
                    let done = match word {
                        "-freeze" | "-drive" => Ok(()),
                        "-deposit" => {
                            deposit = true;
                            Ok(())
                        }
                        "-repeat" | "-r" => after(&mut words).map(|t| period = t),
                        "-cancel" => after(&mut words).map(|t| cancel = Some(t)),
                        "," => match std::mem::take(&mut step).as_slice() {
                            [] => Ok(()),
                            [value] => {
                                steps.push((*value, 0));
                                Ok(())
                            }
                            [value, at] => time(Some(*at), "").map(|t| steps.push((*value, t))),
                            [value, at, unit] => {
                                time(Some(*at), unit).map(|t| steps.push((*value, t)))
                            }
                            more => Err(format!("force: too many words in `{}`", more.join(" "))),
                        },
                        _ if signal.is_none() => {
                            signal = Some(word);
                            Ok(())
                        }
                        _ => {
                            step.push(word);
                            Ok(())
                        }
                    };
                    if let Err(e) = done {
                        return fail(e);
                    }
                }
                let Some(probe) = signal.and_then(|s| k.probe(s)).cloned() else {
                    return fail(format!("force: no signal `{}`", signal.unwrap_or_default()));
                };
                let mut values = vec![];
                for (value, at) in steps {
                    match k.parse(&probe, value) {
                        Ok(bytes) => values.push((at, bytes)),
                        Err(e) => return fail(format!("force: {e}")),
                    }
                }
                if values.is_empty() {
                    return fail("force: a value is missing".into());
                }
                k.force((probe.net, probe.off), values, period, cancel, deposit);
            }
            ("noforce", signals) => {
                let Some(design) = &mut self.design else {
                    return no_design();
                };
                for signal in signals {
                    let Some(probe) = design.k.probe(signal).cloned() else {
                        return fail(format!("noforce: no signal `{signal}`"));
                    };
                    design.k.noforce(probe.net, probe.off, probe.len);
                }
            }
            ("vlib" | "vmap" | "vcom" | "vlog" | "vdel", _) => {
                let done = match name {
                    "vlib" => vlib(args),
                    "vmap" => vmap(args),
                    "vcom" => vcom(args),
                    "vlog" => vlog(args),
                    _ => vdel(args),
                };
                match done {
                    // The Library tab of the window reads the libraries again.
                    Ok(0) => window("library".into()),
                    Ok(_) => return fail(format!("{name} failed")),
                    Err(e) => return fail(e),
                }
            }
            ("vdir", _) => return Some(vdir(args).map_err(tcl::Flow::Error)),
            ("vsim", _) => match cli::parse("vsim", args)
                .and_then(|asked| asked.map_or(Ok(vec![]), |asked| self.vsim(asked)))
            {
                Ok(scripts) => {
                    self.now(tcl);
                    for script in scripts {
                        if let Err(e) = tcl.eval(self, &script) {
                            return Some(Err(e));
                        }
                    }
                }
                Err(e) => return fail(e),
            },
            // `do file.do a b`: the script sees its arguments as `$1`, `$2` and their count as `$argc`.
            ("do", [file, params @ ..]) => {
                let text = match std::fs::read_to_string(tcl::home(file)) {
                    Ok(text) => text,
                    Err(e) => return fail(format!("do: cannot read `{file}`: {e}")),
                };
                tcl.set("argc", &params.len().to_string());
                for (i, param) in params.iter().enumerate() {
                    tcl.set(&(i + 1).to_string(), param);
                }
                // Its commands have shown their results already.
                let outer = std::mem::replace(&mut tcl.script, file.to_string());
                let result = tcl.eval_top(self, &text).map(|_| String::new());
                tcl.script = outer;
                return Some(result);
            }
            ("onbreak", [handler]) => self.on_break = handler.to_string(),
            ("onbreak", []) => return Some(Ok(self.on_break.clone())),
            // What `$finish` or the end of the events does: only `exit` differs from staying.
            ("onfinish", mode) => self.exit_at_end = mode == ["exit"],
            // `radix [-hex | hex ...]`: the radix of values that were given none.
            ("radix", []) => {
                let radix = if self.radix.is_empty() {
                    "symbolic"
                } else {
                    &self.radix
                };
                return Some(Ok(radix.to_string()));
            }
            ("radix", [radix, ..]) => {
                self.radix = match radix.trim_start_matches('-') {
                    "hex" | "hexadecimal" => "hex",
                    "bin" | "binary" => "binary",
                    "oct" | "octal" => "octal",
                    "dec" | "decimal" => "decimal",
                    "unsigned" => "unsigned",
                    "symbolic" | "default" | "ascii" => "",
                    _ => return fail(format!("radix: unknown radix `{radix}`")),
                }
                .to_string();
                window(format!("radix {}", self.radix));
            }
            // `change <signal> <value>`: the value until the design drives the signal again.
            // A variable of the stopped process takes the value at once.
            ("change", [name, value])
                if let Some(design) = &mut self.design
                    && design.k.probe(name).is_none()
                    && let Some(done) = design.k.set_var(name, value) =>
            {
                if let Err(e) = done {
                    return fail(format!("change: {e}"));
                }
                rt::note(rt::Note::Stopped(design.k.stack(), design.k.locals_now()));
            }
            ("change", [signal, value]) => {
                if self
                    .design
                    .as_ref()
                    .is_some_and(|d| d.k.probe(signal).is_none())
                {
                    return fail(format!("change: no signal or variable `{signal}`"));
                }
                let deposit = ["-deposit", signal, value].map(String::from);
                return self.command(tcl, "force", &deposit);
            }
            ("describe", signals) => {
                let Some(design) = &self.design else {
                    return no_design();
                };
                for signal in signals {
                    let Some(probe) = design.k.probe(signal) else {
                        return fail(format!("describe: no signal `{signal}`"));
                    };
                    let what = match (&probe.kind, probe.len) {
                        (rt::Kind::Logic, 1) => "a bit of logic".to_string(),
                        (rt::Kind::Logic, bits) => format!("a vector of {bits} bits of logic"),
                        (rt::Kind::Int, _) => "an integer".to_string(),
                        (rt::Kind::Real, _) => "a real number".to_string(),
                        (rt::Kind::Enum(of), _) => {
                            format!("an enumeration: {}", design.k.enums[*of as usize].join(" "))
                        }
                    };
                    say(&format!("{}: {what}", probe.name));
                }
            }
            // `find signals|nets|ports... <pattern>...`: the names, `*` for any text.
            ("find", [_, patterns @ ..]) => {
                let Some(design) = &self.design else {
                    return no_design();
                };
                let names = design.k.probes.iter().map(|p| &p.name);
                let wanted = |name: &&String| {
                    let pattern = |p: &&str| match p.starts_with('/') {
                        true => tcl::glob(p, name, true),
                        // Without a scope: the signals of the top.
                        false => name.get(1..).and_then(|n| n.split_once('/')).is_some_and(
                            |(_, rest)| !rest.contains('/') && tcl::glob(p, rest, true),
                        ),
                    };
                    patterns.iter().filter(|p| !p.starts_with('-')).any(pattern)
                };
                let found: Vec<String> = names.filter(wanted).cloned().collect();
                return Some(Ok(tcl::join(&found)));
            }
            // `dataset save <name> <file>`: the waveforms so far, for `vsim -view <file>`.
            ("dataset", ["save", _, file]) => {
                let Some(store) = self.design.as_ref().and_then(|d| d.k.waves.clone()) else {
                    let why = "no waveforms are recorded: load the design with `vsim -wlf <file>`";
                    return fail(format!("dataset save: {why}, or in the window"));
                };
                if let Err(e) = save_store(&store, file) {
                    return fail(format!("dataset save: {file}: {e}"));
                }
            }
            // `dataset open <file> [name]`: another run, saved, to compare this one with in the
            // window; `dataset close [name]` ends that.
            ("dataset", ["open", file, ..]) => window(format!("compare {file}")),
            ("dataset", ["close", ..]) => window("compare".into()),
            ("batch_mode", []) => return Some(Ok(u8::from(!self.window).to_string())),
            // The wave view: `wave zoom full | in [f] | out [f] | range <from> <to>`,
            // `wave cursor time -time <t>`, `wave seetime <t>`, and what a saved `wave.do` has.
            ("wave", ["zoom", "full"] | ["zoomfull"]) | ("WaveZoomFull", _) => {
                window("zoom full".into())
            }
            // `configure wave -namecolwidth 220 -justifyvalue left ...`: how the wave view is
            // laid out, one option and its value at a time.
            ("configure", ["wave", options @ ..]) => {
                for option in options.chunks(2) {
                    window(format!("configure {}", option.join(" ")));
                }
            }
            ("wave", ["zoom", way @ ("in" | "out"), factor @ ..]) => {
                let factor = factor.first().and_then(|f| f.parse().ok()).unwrap_or(2.0);
                window(format!("zoom {way} {factor}"));
            }
            ("wave", ["zoom", "range", from, to] | ["zoomrange", from, to])
            | ("WaveRestoreZoom", [from, to]) => match (script_time(from), script_time(to)) {
                (Some(from), Some(to)) if from < to => window(format!("zoom range {from} {to}")),
                _ => return fail(format!("{name}: invalid range `{from}` to `{to}`")),
            },
            ("wave", ["seetime", time] | ["cursor", _, .., "-time", time]) => {
                match script_time(time) {
                    Some(time) => window(format!("cursor {time}")),
                    None => return fail(format!("wave: invalid time `{time}`")),
                }
            }
            // `WaveRestoreCursors {{Cursor 1} {50 ns} 0} ...`: the first one is the cursor.
            ("WaveRestoreCursors", [first, ..]) => {
                let time = tcl::list(first).ok().and_then(|c| script_time(c.get(1)?));
                if let Some(time) = time {
                    window(format!("cursor {time}"));
                }
            }
            ("WaveRestoreCursors", []) => {}
            ("delete", ["wave", signals @ ..]) => {
                let signals = signals.iter().filter(|s| !s.starts_with('-'));
                signals.for_each(|signal| window(format!("delete {signal}")));
            }
            // `write format wave [-window <w>] <file>`: the wave setup as a script for `do`.
            ("write", ["format", "wave", .., file]) => window(format!("write {file}")),
            // `write list <file>`: the List of the window, from the start, as text.
            ("write", ["list", .., file]) => window(format!("list {file}")),
            ("onerror", [handler]) => self.on_error = handler.to_string(),
            // For the window: the diagrams of a scope of the design.
            ("architecture", [scope]) => {
                let Some(((files, verilog, ..), _)) = &self.loaded else {
                    return no_design();
                };
                let design = self.doc.get_or_insert_with(|| documented(files, verilog));
                let unit = scope_unit(design, scope);
                let diagrams = [
                    vfl_doc::block::block_diagram,
                    vfl_doc::block::dataflow_diagram,
                ]
                .map(|of| {
                    unit.and_then(|(e, a)| of(design, e, a))
                        .map(std::sync::Arc::new)
                });
                // Titled as vfl-doc titles them in the data flow.
                let lines = unit.map(|(e, a)| {
                    let (entity, arch) =
                        (&design.entities[e], &design.entities[e].architectures[a]);
                    let (word, assign) = if entity.verilog {
                        ("always", "=")
                    } else {
                        ("process", "<=")
                    };
                    let title = |label: &Option<String>, or: String| label.clone().unwrap_or(or);
                    let processes = (arch.processes.iter())
                        .map(|p| (title(&p.label, format!("{word} @{}", p.line)), p.line));
                    let assignments = (arch.assignments.iter())
                        .map(|s| (title(&s.label, format!("{} {assign}", s.target)), s.line));
                    (arch.file.clone(), processes.chain(assignments).collect())
                });
                rt::note(rt::Note::Blocks(scope.to_string(), diagrams, lines));
            }
            // `mem list`: the memories of the design.
            ("mem", ["list", ..]) => {
                let Some(design) = &self.design else {
                    return no_design();
                };
                let names: Vec<&str> = design.k.arrays.iter().map(|a| a.name.as_str()).collect();
                return Some(Ok(names.join("\n")));
            }
            // `mem load -infile <file> [-format mti|hex|bin|intelhex|mif] [-startaddress <i>]
            // [-endaddress <i>] [-filldata <hex>] <memory>` fills a memory from a file, and
            // `mem save -outfile <file> [-format ...] [-startaddress <i>] [-endaddress <i>]
            // <memory>` writes one. Without a format, a file is read as what it looks like.
            ("mem", [verb @ ("load" | "save"), options @ ..]) => {
                let Some(design) = &mut self.design else {
                    return no_design();
                };
                let (mut from, mut to, mut name) = (None, None, "");
                let (mut file, mut format, mut fill) = (None, None, None);
                let mut fill_radix = None;
                let mut words = options.iter().copied();
                while let Some(word) = words.next() {
                    let mut index = || words.next().and_then(|w| w.parse::<i64>().ok());
                    match word {
                        "-startaddress" => from = index(),
                        "-endaddress" => to = index(),
                        "-infile" | "-i" | "-outfile" | "-o" => file = words.next(),
                        "-format" => format = words.next(),
                        "-filldata" => fill = words.next(),
                        "-fillradix" => fill_radix = words.next(),
                        "-filltype" | "-addressradix" | "-dataradix" | "-wordsperline"
                        | "-skip" => _ = words.next(),
                        _ if word.starts_with('-') => {}
                        _ => name = word,
                    }
                }
                let fail = |why: String| fail(format!("mem {verb}: {why}"));
                let Some((a, low, high)) = memory(&design.k.arrays, name) else {
                    return fail(format!("no memory `{name}`"));
                };
                // `mem load -filldata <word>` alone fills without a file.
                let file = match file {
                    Some(file) => file,
                    None if *verb == "load" && fill.is_some() => "",
                    None => {
                        let missing = "a file is missing: -infile <file> or -outfile <file>";
                        return fail(missing.into());
                    }
                };
                // A word of a file is the bits of an element; an integer is 32 of them.
                let width = match a.kind {
                    rt::Kind::Logic => a.elem,
                    rt::Kind::Int => 32,
                    _ => return fail(format!("`{}` holds neither bits nor integers", a.name)),
                };
                let (from, to) = (from.unwrap_or(low).max(low), to.unwrap_or(high).min(high));
                let place = |address: i64| (address - a.left).unsigned_abs() as usize * a.elem;
                let mut bytes = design.k.peek(a.net, a.off, a.count * a.elem).to_vec();
                if *verb == "save" {
                    let word = |address: i64| {
                        let element = &bytes[place(address)..][..a.elem];
                        match a.kind {
                            rt::Kind::Logic => element.to_vec(),
                            _ => {
                                let n = i64::from_le_bytes(element.try_into().unwrap_or_default());
                                (0..32).rev().map(|i| 2 + ((n >> i) & 1) as u8).collect()
                            }
                        }
                    };
                    let cells: Vec<memfile::Cell> = (from..=to).map(|i| (i, word(i))).collect();
                    let text = memfile::write(format.unwrap_or("mti"), width, &cells);
                    let done =
                        text.and_then(|t| std::fs::write(file, t).map_err(|e| e.to_string()));
                    return match done {
                        Ok(()) => Some(Ok(String::new())),
                        Err(e) => fail(format!("{file}: {e}")),
                    };
                }
                let text = match std::fs::read(file) {
                    _ if file.is_empty() => String::new(),
                    Ok(text) => String::from_utf8_lossy(&text).into_owned(),
                    Err(e) => return fail(format!("{file}: {e}")),
                };
                let format = format.unwrap_or_else(|| memfile::guess(&text));
                let mut cells = match memfile::read(&text, format, width, from, to) {
                    Ok(cells) => cells,
                    Err(e) => return fail(format!("{file}: {e}")),
                };
                // What the file does not give is filled first, when asked.
                if let Some(fill) = fill {
                    // As a file of ModelSim would say it: the radix of the words in a header.
                    let filled = format!(
                        "// dataradix={}\n@{from:x} {}",
                        fill_radix.unwrap_or("hex"),
                        vec![fill; (to - from + 1) as usize].join(" ")
                    );
                    match memfile::read(&filled, "hex", width, from, to) {
                        Ok(mut all) => {
                            all.append(&mut cells);
                            cells = all;
                        }
                        Err(e) => return fail(format!("-filldata `{fill}`: {e}")),
                    }
                }
                let mut outside = 0;
                for (address, word) in cells {
                    if !(from..=to).contains(&address) {
                        outside += 1;
                        continue;
                    }
                    let element = &mut bytes[place(address)..][..a.elem];
                    match a.kind {
                        rt::Kind::Logic => element.copy_from_slice(&word),
                        _ => {
                            // An unknown bit counts as 0; the sign is that of 32 bits.
                            let n = word.iter().fold(0u32, |n, b| n << 1 | u32::from(*b == 3));
                            element.copy_from_slice(&i64::from(n as i32).to_le_bytes());
                        }
                    }
                }
                if outside > 0 {
                    say(&format!(
                        "** Warning: mem load: {outside} words of {file} are outside {from} to {to} of {}; ignored.",
                        a.name
                    ));
                }
                // As `force -deposit`: the memory has it until the design writes it again.
                design
                    .k
                    .force((a.net, a.off), vec![(0, bytes)], 0, None, true);
            }
            // `mem display [-startaddress <i>] [-endaddress <i>] [-format <radix>] <memory>`:
            // its elements, eight on a line after the index of the first.
            ("mem", ["display", options @ ..]) => {
                let Some(design) = &mut self.design else {
                    return no_design();
                };
                let (mut from, mut to, mut radix, mut name) = (None, None, "hex", "");
                let mut words = options.iter().copied();
                while let Some(word) = words.next() {
                    let mut index = || words.next().and_then(|w| w.parse::<i64>().ok());
                    match word {
                        "-startaddress" => from = index(),
                        "-endaddress" => to = index(),
                        "-format" | "-dataradix" => radix = words.next().unwrap_or("hex"),
                        "-addressradix" | "-wordsperline" => _ = words.next(),
                        _ => name = word,
                    }
                }
                let radix = match radix {
                    r if r.starts_with("hex") => "hex",
                    r if r.starts_with("bin") => "binary",
                    r if r.starts_with("oct") => "octal",
                    r => r,
                };
                let Some((a, low, high)) = memory(&design.k.arrays, name) else {
                    return fail(format!("mem display: no memory `{name}`"));
                };
                // The indexes in the order of the declaration, between the two asked for.
                let (from, to) = (from.unwrap_or(low).max(low), to.unwrap_or(high).min(high));
                let indexes: Vec<i64> = match a.down {
                    true => (from..=to).rev().collect(),
                    false => (from..=to).collect(),
                };
                let cell = |i: &i64| {
                    let value = design.k.examine_array(&format!("{}({i})", a.name), radix);
                    [i.to_string(), value.unwrap_or_default()]
                };
                let cells: Vec<[String; 2]> = indexes.iter().map(cell).collect();
                let line = |row: &[[String; 2]]| {
                    let values: Vec<&str> = row.iter().map(|c| c[1].as_str()).collect();
                    format!("{}: {}", row[0][0], values.join(" "))
                };
                let text: Vec<String> = cells.chunks(8).map(line).collect();
                rt::note(rt::Note::Memory(a.name.clone(), cells));
                return Some(Ok(text.join("\n")));
            }
            ("quietly", [_, ..]) => {
                // The command loop turns it back on after this command.
                tcl.echo = false;
                return Some(tcl.call(self, args));
            }
            _ if IGNORED.contains(&name) => {}
            _ if MISSING.contains(&name) => {
                say(&format!(
                    "** Warning: the command `{name}` is not supported yet; ignored."
                ));
            }
            _ => return None,
        }
        Some(Ok(String::new()))
    }
}

/// `vdbg run <top>`: simulates a top of the vfl project around the current directory. vfl finds
/// the files, their libraries and their order, so there is nothing to compile or map first.
fn run_project(args: &[String]) -> Result<u8, String> {
    let Some(asked) = cli::parse::<cli::Run>("run", args)? else {
        return Ok(0);
    };
    let mut script: Vec<String> = asked.scripts.iter().map(do_script).collect();
    let generics =
        cli::generics(&asked.generics, &asked.forced).map_err(|e| format!("run: {e}"))?;
    let (top, plusargs) = (asked.top, asked.plusargs);
    // With the window the design waits for commands; without it, it runs to its end.
    if script.is_empty() && !asked.gui {
        script.push("run -all; quit".into());
    }
    let (project, files, verilog) = project_files("run", Some(&top))?;
    out!(
        "# vdbg run {}: {} files of the project at {}",
        args.join(" "),
        files.len() + verilog.len(),
        project.root.dir.display()
    );
    #[cfg(feature = "gui")]
    if asked.gui {
        // As `vsim` does: the session has a thread of its own, the window keeps the main one.
        let (files, verilog, top, script) =
            (files.clone(), verilog.clone(), top.clone(), script.clone());
        let (generics, plusargs) = (generics.clone(), plusargs.clone());
        let session = move |commands: mpsc::Receiver<String>| {
            let mut session = Session {
                debug: true,
                window: true,
                ..Session::default()
            };
            match session.load(&files, &verilog, &top, &generics, &plusargs) {
                Ok(()) => out!("# Loading {}", top.rsplit('.').next().unwrap_or(&top)),
                Err(e) => out!("# ** Error: {e}"),
            }
            let code = session.interact(&script, |_| commands.recv().ok());
            session.save_waves();
            code
        };
        match gui::run(session) {
            Ok(code) => return Ok(code),
            Err(e) => println!("# No window ({e}): running on the command line."),
        }
    }
    let mut session = Session::default();
    session.load(&files, &verilog, &top, &generics, &plusargs)?;
    out!("# Loading {}", top.rsplit('.').next().unwrap_or(&top));
    Ok(session.interact(&script, console))
}

/// The project around the current directory, and its files as `vsim` loads them: the VHDL
/// ones (with the vendor models the design needs first) and the Verilog ones with their
/// options. Only what `top` needs when one is given.
#[allow(clippy::type_complexity)]
fn project_files(
    command: &str,
    top: Option<&str>,
) -> Result<
    (
        vfl_project::Project,
        Vec<(String, Standard, PathBuf)>,
        Vec<(PathBuf, Vec<String>)>,
    ),
    String,
> {
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let project = vfl_project::Project::load(vfl_project::find_root(&cwd))
        .map_err(|e| format!("{command}: {e}"))?;
    for (path, why) in &project.unreadable {
        out!("** Warning: cannot read `{}`: {why}", path.display());
    }
    // Only what the top needs: an error in an unrelated file of the project does not matter.
    let order = vfl_project::compile_order(&project, top).map_err(|e| format!("{command}: {e}"))?;
    let (vhdl, verilog): (Vec<_>, Vec<_>) = order
        .steps
        .into_iter()
        .partition(|s| s.language == vfl_project::Language::Vhdl);
    // Each file with the include directories and macros vfl parses it with: those of
    // `vfl.toml`, then those of the tool files that list it, and the `define_files`.
    let (config, root) = (&project.config, &project.root.dir);
    let define_files = (config.verilog.define_files.iter())
        .map(|f| format!("{}{}", cg::DEFINE_FILE, root.join(f).display()));
    let define_files: Vec<String> = define_files.collect();
    let verilog: Vec<(PathBuf, Vec<String>)> = verilog
        .into_iter()
        .map(|s| {
            let (dirs, defines) = vfl_project::verilog_settings(config, root, &s.path);
            let dirs = dirs.iter().map(|d| format!("+incdir+{}", d.display()));
            let defines = defines.iter().map(|d| format!("+define+{d}"));
            let options = dirs.chain(defines).chain(define_files.iter().cloned());
            (s.path, options.collect())
        })
        .collect();
    let standard = project.config.standard();
    let mut files = vendor_models(&project.vendor_stubs())?;
    let project_files = vhdl.into_iter();
    files.extend(project_files.map(|s| (s.library.to_ascii_lowercase(), standard, s.path)));
    Ok((project, files, verilog))
}

/// `vdbg check`: every file of the project analyzed as `vcom` and `vlog` do, its errors shown.
fn check_project(args: &[String]) -> Result<u8, String> {
    if cli::parse::<cli::Check>("check", args)?.is_none() {
        return Ok(0);
    }
    let (project, files, verilog) = project_files("check", None)?;
    let ours: std::collections::HashSet<&PathBuf> =
        (project.files.iter()).map(|f| &f.path).collect();
    let (_, mut errors) = analyze(&files, |p| ours.contains(&p.to_path_buf()), None)?;
    for (path, options) in &verilog {
        if let Err(found) = cg::verilog_check(path, options) {
            found.iter().for_each(|e| out!("** Error: {e}"));
            errors += found.len();
        }
    }
    let count = ours.len();
    out!(
        "# vdbg check: {count} files of the project at {}, {errors} error(s)",
        project.root.dir.display()
    );
    Ok(u8::from(errors > 0))
}

/// `vdbg test`: every testbench of the project, each run by a `vdbg run` of its own,
/// several at a time.
fn test_project(args: &[String]) -> Result<u8, String> {
    let Some(asked) = cli::parse::<cli::Test>("test", args)? else {
        return Ok(0);
    };
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let project = vfl_project::Project::load(vfl_project::find_root(&cwd))
        .map_err(|e| format!("test: {e}"))?;
    let (design, spec) = vfl_doc::load_spec(&project, &vfl_config::DocConfig::default())
        .map_err(|e| format!("test: {e}"))?;
    let mut tops: Vec<String> = Vec::new();
    // The testbench entity of each top, `lib.name` in lower case: what `@verifies` names.
    let mut entity_of: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for entity in design.entities.iter().filter(|e| e.is_testbench()) {
        let key = entity.name.to_ascii_lowercase();
        let configurations = (design.configurations.iter())
            .filter(|(_, _, of)| *of == key)
            .map(|(lib, name, _)| format!("{lib}.{name}"));
        let before = tops.len();
        tops.extend(configurations);
        if tops.len() == before {
            tops.push(format!("{}.{}", entity.library, entity.name));
        }
        let unit = format!("{}.{}", entity.library, entity.name).to_ascii_lowercase();
        for top in &tops[before..] {
            entity_of.insert(top.clone(), unit.clone());
        }
    }
    let wanted = |t: &String| {
        let t = t.to_ascii_lowercase();
        asked.filters.is_empty()
            || (asked.filters.iter()).any(|f| t.contains(&f.to_ascii_lowercase()))
    };
    tops.retain(wanted);
    tops.sort();
    tops.dedup();
    if tops.is_empty() {
        return Err("test: no testbench (an entity or a module without ports) matches".into());
    }
    let exe = std::env::current_exe().map_err(|e| format!("test: {e}"))?;
    let options: Vec<String> = (asked.generics.iter().map(|g| format!("-g{g}")))
        .chain(asked.forced.iter().map(|g| format!("-G{g}")))
        .collect();
    let jobs = (asked.jobs)
        .or_else(|| std::thread::available_parallelism().ok().map(|n| n.get()))
        .unwrap_or(1)
        .max(1);
    out!("# vdbg test: {} testbenches, {jobs} at a time", tops.len());
    let start = std::time::Instant::now();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..jobs.min(tops.len()) {
            scope.spawn(|| {
                while let Some(top) =
                    tops.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                {
                    let begun = std::time::Instant::now();
                    let mut command = std::process::Command::new(&exe);
                    command.arg("run").args(&options).arg(top);
                    let (passed, text) = match bench(command, asked.timeout) {
                        Ok((ok, text)) => (ok && !failed(&text), text),
                        Err(e) => (false, format!("** Error: test: cannot run vdbg: {e}")),
                    };
                    let seconds = begun.elapsed().as_secs_f64();
                    let verdict = if passed { "PASS" } else { "FAIL" };
                    out!("# {verdict} {top} ({seconds:.1} s)");
                    if !passed {
                        text.lines().for_each(|l| out!("#   {l}"));
                    }
                    let result = (top.clone(), passed, seconds, text);
                    results.lock().unwrap().push(result);
                }
            });
        }
    });
    let mut results = results.into_inner().unwrap();
    results.sort_by(|a, b| a.0.cmp(&b.0));
    let failures = results.iter().filter(|r| !r.1).count();
    let seconds = start.elapsed().as_secs_f64();
    let passed = results.len() - failures;
    out!("# {passed} passed, {failures} failed ({seconds:.1} s)");
    let verified = requirements(&spec, &results, &entity_of);
    if let Some(path) = &asked.junit {
        std::fs::write(path, junit(&results, seconds, &verified))
            .map_err(|e| format!("test: cannot write `{}`: {e}", path.display()))?;
    }
    Ok(u8::from(failures > 0))
}

/// Prints what the testbenches that ran say of each `@req` of the project, from the
/// `@verifies` comments in them: verified when all of them passed, failed when one failed,
/// not tested otherwise. Gives the requirements each top verifies, for the JUnit report.
fn requirements(
    spec: &[vfl_doc::spec::SpecItem],
    results: &[(String, bool, f64, String)],
    entity_of: &std::collections::HashMap<String, String>,
) -> std::collections::HashMap<String, Vec<String>> {
    use vfl_doc::spec::TagKind;
    let mut by_top: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    let reqs: Vec<&String> = (spec.iter())
        .filter(|i| i.kind == TagKind::Requirement)
        .filter_map(|i| i.ids.first())
        .collect();
    if reqs.is_empty() {
        return by_top;
    }
    let unit = |i: &vfl_doc::spec::SpecItem| {
        format!("{}.{}", i.unit.library, i.unit.name).to_ascii_lowercase()
    };
    let mut lines = Vec::new();
    let (mut ok, mut bad, mut untested) = (0, 0, 0);
    for id in reqs {
        let units: Vec<String> = (spec.iter())
            .filter(|i| i.kind == TagKind::Verifies && i.ids.contains(id))
            .map(unit)
            .collect();
        let ran: Vec<&(String, bool, f64, String)> = (results.iter())
            .filter(|r| entity_of.get(&r.0).is_some_and(|u| units.contains(u)))
            .collect();
        for r in &ran {
            by_top.entry(r.0.clone()).or_default().push(id.clone());
        }
        let names = |rs: &[&&(String, bool, f64, String)]| {
            rs.iter()
                .map(|r| r.0.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let failing: Vec<_> = ran.iter().filter(|r| !r.1).collect();
        lines.push(if ran.is_empty() {
            untested += 1;
            format!("{id} not tested")
        } else if failing.is_empty() {
            ok += 1;
            format!(
                "{id} verified by {}",
                names(&ran.iter().collect::<Vec<_>>())
            )
        } else {
            bad += 1;
            format!("{id} FAILED in {}", names(&failing))
        });
    }
    out!("# requirements: {ok} verified, {bad} failed, {untested} not tested");
    lines.iter().for_each(|l| out!("#   {l}"));
    by_top
}

/// Runs one testbench to its end, or stops it after `timeout` seconds: whether it exited
/// with success, and its output.
fn bench(
    mut command: std::process::Command,
    timeout: Option<f64>,
) -> std::io::Result<(bool, String)> {
    // The output goes to a file, which never fills up as a pipe does while we wait.
    static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("vdbg-test-{}-{n}.log", std::process::id()));
    let log = std::fs::File::create(&path)?;
    let mut child = command
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()?;
    let begun = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if timeout.is_some_and(|t| begun.elapsed().as_secs_f64() >= t) {
            child.kill().ok();
            child.wait()?;
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    let mut text = String::from_utf8_lossy(&std::fs::read(&path)?).into_owned();
    std::fs::remove_file(&path).ok();
    if status.is_none() {
        let t = timeout.unwrap_or_default();
        text += &format!("** Error: test: stopped after {t} s (-timeout)\n");
    }
    Ok((status.is_some_and(|s| s.success()), text))
}

/// Whether the output of a run reports an error, a failure or a fatal error.
fn failed(text: &str) -> bool {
    text.lines().any(|l| {
        let l = l.trim_start_matches('#').trim_start();
        ["** Error", "** Failure", "** Fatal"]
            .iter()
            .any(|w| l.starts_with(w))
    })
}

/// The results as a JUnit XML report: (top, passed, seconds, output) each.
fn junit(
    results: &[(String, bool, f64, String)],
    seconds: f64,
    verified: &std::collections::HashMap<String, Vec<String>>,
) -> String {
    let escape = |t: &str| {
        // XML 1.0 has no control characters but these: a report may print an ANSI colour.
        let t: String = (t.chars())
            .filter(|c| !c.is_control() || matches!(c, '\t' | '\n' | '\r'))
            .collect();
        t.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    };
    let failures = results.iter().filter(|r| !r.1).count();
    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuite name=\"vdbg\" tests=\"{}\" \
         failures=\"{failures}\" time=\"{seconds:.3}\">\n",
        results.len()
    );
    for (top, passed, time, text) in results {
        xml += &format!("  <testcase name=\"{}\" time=\"{time:.3}\"", escape(top));
        // The requirements the testbench verifies, as CI dashboards read properties.
        let properties = match verified.get(top) {
            Some(ids) => format!(
                "    <properties><property name=\"requirements\" value=\"{}\"/></properties>\n",
                escape(&ids.join(", "))
            ),
            None => String::new(),
        };
        if *passed {
            xml += &match properties.is_empty() {
                true => "/>\n".to_string(),
                false => format!(">\n{properties}  </testcase>\n"),
            };
            continue;
        }
        xml += &format!(">\n{properties}");
        let first = text.lines().find(|l| failed(l)).unwrap_or("failed");
        let first = first.trim_start_matches('#').trim();
        xml += &format!(
            "    <failure message=\"{}\">{}</failure>\n  </testcase>\n",
            escape(first),
            escape(text)
        );
    }
    xml + "</testsuite>\n"
}

/// The simulation models of vendor libraries the design uses and the project lacks: a
/// library compiled here (`vlib altera_mf; vcom -work altera_mf ...`), else Intel's models
/// from the Quartus installation.
fn vendor_models(libraries: &[&str]) -> Result<Vec<(String, Standard, PathBuf)>, String> {
    let mut files = Vec::new();
    for &lib in libraries {
        let mut found = sources(&library_dir(lib));
        let mut tried = Vec::new();
        if found.is_empty() {
            (found, tried) = quartus_models(lib);
        }
        if found.is_empty() {
            let tried: String = tried.iter().map(|t| format!("\n  {t}")).collect();
            return Err(format!(
                "run: library `{lib}` is used but no file of the project is in it. Compile its \
                 simulation models here (`vdbg vlib {lib}`, then `vdbg vcom -work {lib} <files>`: \
                 Quartus has them in `quartus/eda/sim_lib`, Vivado in `data/vhdl/src`), or set \
                 QUARTUS_ROOTDIR to the `quartus` folder of an Intel installation.{}",
                if tried.is_empty() {
                    String::new()
                } else {
                    format!(" Looked in:{tried}")
                }
            ));
        }
        files.extend(
            found
                .into_iter()
                .map(|(std, path)| (lib.to_string(), std, path)),
        );
    }
    Ok(files)
}

/// Intel's VHDL models of a library, from `$QUARTUS_ROOTDIR/eda/sim_lib` or a default
/// installation folder.
// shortcut: altera_lnsim's models are SystemVerilog, so it is not taken; add it with the Verilog files of `run` if a design needs it.
/// Also says where it looked, and what was missing there, for the error when nothing is found.
fn quartus_models(lib: &str) -> (Vec<(Standard, PathBuf)>, Vec<String>) {
    let names: &[&str] = match lib {
        "altera_mf" => &["altera_mf_components.vhd", "altera_mf.vhd"],
        "lpm" => &["220pack.vhd", "220model.vhd"],
        "altera" => &["altera_primitives_components.vhd", "altera_primitives.vhd"],
        _ => return (Vec::new(), Vec::new()),
    };
    let env = ["QUARTUS_ROOTDIR_OVERRIDE", "QUARTUS_ROOTDIR"].map(|v| {
        std::env::var(v)
            .ok()
            .map(|r| quartus_root(&r))
            .filter(|r| !r.as_os_str().is_empty())
    });
    let defaults = [
        "~/intelFPGA*/*/quartus",
        "~/altera*/*/quartus",
        "/opt/intelFPGA*/*/quartus",
        "/opt/altera*/*/quartus",
        "C:/intelFPGA*/*/quartus",
        "C:/altera*/*/quartus",
    ];
    // The newest default installation first: version folders sort by name.
    // A pattern that matches nothing comes back as written: only existing folders count.
    let mut installed: Vec<PathBuf> = (defaults.iter().flat_map(|p| tcl::files(p)))
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .collect();
    installed.sort();
    let mut roots: Vec<PathBuf> = env.into_iter().flatten().collect();
    roots.extend(installed.into_iter().rev());
    roots.dedup();
    let mut tried = Vec::new();
    for root in roots {
        // `QUARTUS_ROOTDIR` may name the installation folder, `quartus` or `quartus/bin64`.
        let candidates = [
            root.join("eda"),
            root.join("quartus/eda"),
            root.join("../eda"),
        ];
        let Some(dir) = candidates
            .iter()
            .map(|e| e.join("sim_lib"))
            .find(|d| d.is_dir())
        else {
            tried.push(format!("{}: no `eda/sim_lib` folder", root.display()));
            continue;
        };
        let missing: Vec<&str> = names
            .iter()
            .copied()
            .filter(|n| !dir.join(n).is_file())
            .collect();
        if missing.is_empty() {
            let found = names.iter().map(|n| (Standard::Vhdl1993, dir.join(n)));
            return (found.collect(), tried);
        }
        tried.push(format!("{}: no {}", dir.display(), missing.join(", ")));
    }
    (Vec::new(), tried)
}

/// The folder an environment variable names: without quotes or blanks around it, and an
/// MSYS or Cygwin path (`/c/intelFPGA/...`, `/cygdrive/c/...`) made a Windows one.
fn quartus_root(value: &str) -> PathBuf {
    let v = value.trim().trim_matches('"').trim();
    if cfg!(windows) {
        let rest = v.strip_prefix("/cygdrive/").or_else(|| v.strip_prefix('/'));
        if let Some(rest) = rest
            && let Some((drive, tail)) = rest.split_once('/').or(Some((rest, "")))
            && drive.len() == 1
        {
            return PathBuf::from(format!("{drive}:/{tail}"));
        }
    }
    PathBuf::from(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `run 2 min` and `run 1 hr` take ModelSim's units.
    #[test]
    fn long_times() {
        assert_eq!(
            parse_time(&["2", "min"]),
            Some(120 * rt::FS_PER_NS * 1_000_000_000)
        );
        assert_eq!(
            parse_time(&["1hr"]),
            Some(3_600 * rt::FS_PER_NS * 1_000_000_000)
        );
    }

    /// The JUnit report stays well-formed XML whatever a testbench printed.
    #[test]
    fn junit_controls() {
        let results = [(
            "tb".to_string(),
            false,
            0.0,
            "** Error: \x1b[31mred\0".to_string(),
        )];
        let xml = junit(&results, 0.0, &Default::default());
        assert!(!xml.chars().any(|c| c.is_control() && c != '\n'), "{xml}");
        assert!(xml.contains("** Error: [31mred"), "{xml}");
    }

    /// A scope of the design tree is found in the model its diagrams are drawn from.
    #[test]
    fn scopes_of_diagrams() {
        let file = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/counter.vhd");
        let design = documented(&[("work".into(), Standard::Vhdl2008, file)], &[]);
        let (entity, arch) = scope_unit(&design, "/counter_tb/dut").unwrap();
        assert_eq!(design.entities[entity].name, "counter");
        assert_eq!(design.entities[entity].architectures[arch].name, "rtl");
        assert!(scope_unit(&design, "/counter_tb/other").is_none());
        let (top, arch) = scope_unit(&design, "/counter_tb").unwrap();
        assert!(vfl_doc::block::block_diagram(&design, top, arch).is_some());
    }

    /// The modules of a Verilog file have their diagrams too.
    #[test]
    fn scopes_of_verilog() {
        let file = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/verilog_hier.v");
        let design = documented(&[], &[(file, vec![])]);
        let (module, body) = scope_unit(&design, "/hier_tb/dut").unwrap();
        assert_eq!(design.entities[module].name, "mid");
        assert!(vfl_doc::block::block_diagram(&design, module, body).is_some());
        assert!(scope_unit(&design, "/hier_tb/dut/inner").is_some());
    }
}
