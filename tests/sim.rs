//! Runs the command-line tools on the test designs and compares the
//! transcripts with the stored ones, which were checked against GHDL 4.1
//! (same messages at the same simulation times).
//! Set `VDBG_BLESS=1` to rewrite them.

use std::path::Path;
use std::process::Command;

fn run(dir: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_vdbg")).args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "vdbg {args:?} failed:\n{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

fn check(name: &str, top: &str) -> std::path::PathBuf {
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let dir = std::env::temp_dir().join(format!("vdbg-test-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    run(&dir, &["vlib", "work"]);
    run(&dir, &["vcom", "-2008", tests.join(format!("{name}.vhd")).to_str().unwrap()]);
    let out = run(&dir, &["vsim", "-c", "-do", "vcd file out.vcd; run -all; quit", top]);
    let out = out.replace(tests.to_str().unwrap(), "<tests>");
    let golden = tests.join(format!("{name}.transcript"));
    if std::env::var_os("VDBG_BLESS").is_some() {
        std::fs::write(&golden, &out).unwrap();
    }
    assert_eq!(out, std::fs::read_to_string(&golden).unwrap_or_default(), "transcript of {name} changed");
    dir
}

#[test]
fn counter() {
    let dir = check("counter", "counter_tb");
    let vcd = std::fs::read_to_string(dir.join("out.vcd")).unwrap();
    // The port `count` of the instance and the signal it is connected to are one net.
    assert_eq!(vcd.matches(" count $end").count(), 2, "{vcd}");
    // The counter wrapped to 4 at the 20th rising edge, 215 ns.
    assert!(vcd.contains("#215000000\n1n0\nb0100 "), "{vcd}");
}

#[test]
fn features() {
    check("features", "features_tb");
}
