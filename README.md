# vdbg

A compiled VHDL and Verilog simulator and debugger in Rust, meant as an open-source
replacement for ModelSim/Questa: the same commands for scripts and CI, and
a window for debugging.

vdbg parses and resolves names with [vfl](https://github.com/thewenneur/vhdl-fmt-lint),
elaborates the design, compiles every process to native code with
[Cranelift](https://cranelift.dev), and runs it on an event-driven kernel. It runs the NEORV32 processor's testbench about 4
times faster than GHDL: see [benchmarks](docs/benchmarks.md).

**Status: first release (0.1).** vdbg runs real open-source designs with the same results as
GHDL or Icarus Verilog: the NEORV32 and PicoRV32 processors, NERV, the OSVVM libraries and
the open-logic library. It passes 1603 of the 1608 compliant tests of the Billowitch VHDL-93
suite. What is still missing is listed under "Not supported yet"; what it refuses, it
refuses with an error that names the construct, never silently.

## Install

Download the archive for your system from the
[releases](https://github.com/thewenneur/vdbg/releases) page (Linux x86_64, Windows x86_64,
macOS on Apple silicon or Intel), unpack it and put `vdbg` (`vdbg.exe`) on your `PATH`.
`SHA256SUMS` lists the checksum of each archive.

On macOS the binary is not signed: the first time, allow it in System Settings > Privacy &
Security, or run `xattr -d com.apple.quarantine vdbg`.

### From source

vdbg builds with Rust 1.88 or newer ([rustup](https://rustup.rs)) and git 2.29 or newer.

    git clone https://github.com/thewenneur/vdbg
    cargo install --locked --path vdbg

This puts `vdbg` in `~/.cargo/bin` (`%USERPROFILE%\.cargo\bin` on Windows),
which rustup adds to `PATH`. Add `--no-default-features` to build the command
line alone, without the window.

`cargo install --git` does not work: the repository uses SHA-256 object names,
which cargo cannot fetch yet, so clone it with git first.

The same steps apply on Linux, macOS and Windows. On Windows, `cargo` needs the MSVC build
tools that rustup offers to install.

## Usage

    vdbg vlib work
    vdbg vcom -2008 tests/counter.vhd
    vdbg vsim -c -do "vcd file wave.vcd; run -all; quit" counter_tb

Or, with no library to create and nothing to compile first:

    vdbg run counter_tb

`vdbg run [-gui] [-g<name>=<value>] [-do <commands or file>] <top>` simulates a top of
the [vfl](https://github.com/thewenneur/vhdl-fmt-lint) project around the
current directory: vfl finds the source files, the library of each and the
VHDL standard (`vfl.toml` if there is one, inference otherwise), the same way
its linter and language server do. Only the files the top needs are read.
Without `-do` it runs `run -all; quit`. With `-gui` the window opens on the
loaded design, as `vsim` does, and waits for commands. It writes no library
directory. A vendor library the design uses and the project lacks (`altera_mf`, `lpm`,
`altera`, `unisim`...) comes from a library compiled with `vdbg vcom -work <library>` in
the current directory or `modelsim.ini`, else, for `altera_mf`, `lpm` and `altera`, from
the `eda/sim_lib` models of Quartus (`$QUARTUS_ROOTDIR`, or a default installation folder
such as `~/intelFPGA/<version>/quartus`).

`vdbg test [-j <n>] [-timeout <seconds>] [-junit <file>] [-g<name>=<value>] [<word>...]` runs every testbench of
the project (an entity or module without ports, or each configuration of one), several at a
time, each as `vdbg run` would. A testbench fails when it reports `** Error`, `** Failure` or
`** Fatal`, or cannot be loaded; its output is shown then, and `vdbg test` exits with 1. The
words keep only the testbenches whose name contains one. `-timeout` stops and fails a testbench
that runs longer. `-junit` writes the results as
JUnit XML for CI.

When the project has requirements in spec comments (`-- @req TX-1: ...`, read as
[vfl spec](https://github.com/thewenneur/vhdl-fmt-lint/blob/main/docs/spec.md) reads them),
`vdbg test` also prints each one as verified (every testbench whose `-- @verifies TX-1`
names it passed), failed, or not tested, and the JUnit report gives each testbench a
`requirements` property. Requirements never change the exit status.

`vdbg check` analyzes every file of the project as `vcom` and `vlog` would, shows the errors
and exits with 1 when there is one; it simulates nothing.

A link to the binary named `vlib`, `vmap`, `vcom`, `vlog`, `vsim` or `vdel` runs that command,
so existing scripts work unchanged.

`vdbg -help` lists the commands and `vdbg <command> -help` (or `vsim -help`
through a link, or in a script) describes every option of one. Options are
written with one dash as ModelSim does, two dashes work too. An option of
ModelSim that vdbg does not have is ignored with a warning, so that a script
written for ModelSim still runs.

| Command | Supported |
|---|---|
| `vlib <lib>` | creates the library directory |
| `vmap <lib> <dir>` | writes the mapping to `modelsim.ini` |
| `vcom [-work <lib>] [-93\|-2008\|-2019] <files>` | syntax and name errors are reported as `** Error: file(line): ...`; the default standard is 2008 |
| `vlog [-work <lib>] [+incdir+<dir>] [+define+<NAME>[=<value>]] <files>` | Verilog files; see "Verilog" below for what is simulated |
| `vdel -all [-lib <lib>]` | deletes a library |
| `vdir [-lib <lib>]` | lists the design units of the libraries, each as `KIND name` |
| `vdbg clean` | deletes every library: `work` and those mapped in `modelsim.ini` |
| `vsim -c [-debug] [-do <commands or file>] [-g<name>=<value>] [-G<name>=<value>] [+<plusarg>[=<value>]] [<top>]` | loads the top if one is named, runs the scripts, then reads commands from standard input; see "Scripts" |

### The window

`vsim` without `-c` opens a window, with the design ready for breakpoints:

![The window of vdbg: signals, waveforms and the Tcl shell](docs/window.png)

- **Tcl shell** tab: the transcript, errors in red and warnings in yellow (a click on
  a line that ends with `File: <file>(<line>)` shows that line in the Source
  tab), and a command line that takes every
  command of "Scripts" below (`run 100 ns`, `examine`, `force`, `bp`, `do
  file.do`...), with the up and down arrows for the commands typed before.
  **Script** tab: an editor to write or open a script and run it. The page
  icon of the toolbar opens the file chooser of the system and runs the Tcl
  or `.do` file chosen there (`do <file>`); a right click on it lists the
  last scripts run, as does **Recent** in the Script tab.
- **Design**: the hierarchy as a tree; a click on a scope lists its signals
  in Objects, a right click adds them all to the waves.
- **Objects**: the signals of that scope with their value at the cursor, or,
  with a text in the search box, the signals of the whole design whose path
  has it. Double click adds one to the waves, as `add wave <signal>` or
  `add wave *` does; the name of a record or of an array adds its elements.
- **Waves**: click sets the cursor, the wheel moves in time, Ctrl and the
  wheel zooms, as `+`, `-` and `F` (the whole run) do; a drag on the ruler
  zooms to the times it covers, and the pointer over a trace tells the value
  and the time there. A click on a name
  selects the signal: the left and right arrows, or **< Edge** and **Edge
  >**, move the cursor to its change before or after, and Delete removes it.
  Shift and click sets a marker, and the time between it and the cursor
  shows. The menu of a name also moves the signal up or down and shows it in
  the design tree. Right click on a name removes the signal or sets its radix
  (hex, binary, octal, decimal, unsigned, symbolic), as `add wave -radix
  <radix> <signal>` or `add wave -hex <signal>` does; the other options of
  `add wave` in a `wave.do` written by ModelSim are skipped. Fixed-point
  vectors (`sfixed`, `ufixed`) show as decimal numbers, or in binary with
  their point (`1111.1010`).
  Enumerations show their literals, each in a colour of its own, so that the
  states of a state machine read at a glance, also zoomed out.
  The signals of the wave view stay through `restart` and a design loaded
  again, and come back in the next session: they are kept per top in
  `.vdbg/<top>.wave.do`, a script of `add wave` commands, with their radix.
  `add wave -divider <title>` puts a title between signals, as **Divider
  above** in the menu of a name does; its menu renames it. `-group <name>`
  gives such a title too, and its signals go under it. A click on a title
  folds its signals away. Dragging a name or a title moves the row. A double
  click on a vector shows a row for each of its bits. The menu of a name
  copies its value or its path, and **Radix** in the toolbar sets the radix
  of the selected signals, or of all those without one when none is selected.
  The **FSM** tab draws the states that an enumeration signal took in the
  run and the steps between them, with how often each was taken; the state
  at the cursor is lit, states never reached are grey, and a click on a
  state moves the cursor to the next time it is entered. It is drawn from
  the recorded values, so it shows what the run did, not what the source
  allows.
  **Curve (analog)** in the menu of a name, or `add wave -format analog
  <signal>`, draws the numbers of an integer or a vector as a curve between
  the lowest and the highest of the view. A real is drawn too; a vector
  counts as its radix says (`decimal` is signed, `unsigned`), else as its
  type does (`signed` and `sfixed` are signed).
  **Colour** in the same menu, or `add wave -color <name>` (one of the nine
  of the menu, a shade of them such as `OrangeRed`, or `#rrggbb`), gives a
  signal its own colour; unknown and high-impedance values keep theirs.
  Faint lines behind the waves continue the ticks of the time scale.
  **Detach** on a pane (each tab at the bottom, Design, Objects, the waves)
  moves it into a window of its own, for a second screen; **Attach** there,
  or closing that window, puts it back.
  **short names** beside the `Signal` title shows the names without their
  path; the path stays in the text under the pointer.
  The **Architecture** tab draws the scope selected in the design tree: its
  instances as blocks wired by their signals (**Blocks**), or with its
  processes and assignments too (**Data flow**). A double click on a block
  goes into it, or, on a process or an assignment, shows its source line. **-** and **+**, or Ctrl and the wheel, change the scale
  of the drawing, and **Fit** shows it whole. The theme, the short names,
  that scale and the detached panes, with the places of their windows, are
  kept for the next time. The arrow at
  the left goes up to the scope that holds the one shown, and a view the
  scope does not have (no instance, or no process) is greyed. The value of a signal at the cursor is beside its name on its wire, and in
  the text under the pointer on its name or its port; a click there adds
  the signal to the waves. The diagrams are placed by vfl-doc from the source, VHDL
  or Verilog.
  **Show its drivers** and **Show its readers** in the menu of a signal (in
  the waves, in Objects, on a name of the Architecture diagram) list,
  in the shell, the processes that assign it or wait on it; a click on one
  shows its source.
  The **Locals** tab shows, while the run is stopped at a breakpoint or
  after a step, the calls that lead to the statement (a click shows the
  line) and the variables of that process and of its subprograms, with
  their values; a double click on a value changes it (`change`). The **Memory** tab shows 256 elements of a memory (an array
  too large for one signal per element) from an index, in a radix; it is
  read again each time the run stops. A double click on an element changes
  it: the word typed, in the radix shown, is written at Enter (`mem load
  -filldata <word> [-fillradix <radix>] -startaddress <i> -endaddress <i>
  <memory>`, which fills a range without a file). `mem list` and `mem display
  [-startaddress <i>] [-endaddress <i>] [-format <radix>] <memory>` give
  the same in scripts.
  `mem load -infile <file> [-format mti|hex|bin|intelhex|mif]
  [-startaddress <i>] [-endaddress <i>] [-filldata <hex>] <memory>` fills a
  memory from a file: words in hexadecimal or binary (as `$readmemh` takes
  them, `@address` included), ModelSim's `mti` listing, Intel HEX, or an
  Altera MIF; without `-format` the content tells which (binary words need
  `-format bin`). `mem save -outfile <file> [-format ...] <memory>` writes
  one. **Load** and **Save** of the Memory tab do the same with the file
  named beside them; without a name, or with **...**, they open the file
  chooser of the system. In Intel HEX, a word wider than 8 bits is its bytes,
  the most significant first, at a word address, as Quartus writes them.
  What is loaded stays until the design writes the element again.
  The window has a dark and a light theme, chosen in the toolbar (or as
  the system has it); the choice is kept in `vdbg/theme` of the user's
  configuration directory.
  In **Objects**, Ctrl and a click selects one more signal, Shift and a
  click all those in between, **All** every one listed; **Add to the
  waves** then adds them together.
  The **Library** tab lists the design units of each library, as `vdir`
  does; a double click on an entity or a module simulates it. The list
  follows `vcom`, `vlog`, `vlib` and `vdel` typed in the window; **Refresh**
  reads the libraries again after a compilation made elsewhere.
  The **List** tab shows the signals of the wave view as a table, a line for
  each time one of them changes, from the start or from the cursor; a click
  on a line moves the cursor there. `add list` adds signals as `add wave`
  does, and `write list <file>` writes the List from the start as text.
  Dragging one of several selected rows moves them all. **Find value** in
  the toolbar moves the cursor to the next time the selected signal shows
  the value typed, in its radix.
  Ctrl and a click selects one more signal, Shift and a click all those in
  between, Ctrl+A all; Delete, the radix and **Remove** then hold for all of
  them, and Ctrl+C copies their names and values at the cursor.
  `vsim -wlf <file> <top>` saves the waveforms of every signal when the
  design is left, and `dataset save sim <file>` at once; `vsim -view <file>`
  opens them later in the window, without the design. The file is in a
  format of vdbg's own, not ModelSim's WLF. A file that is cut short is
  refused, and one that is damaged inside reads as far as it goes.
  `dataset open <file>` compares the run with one that was saved: where a
  signal of the wave view differs from the saved run, its trace is red, and
  **< Diff** and **Diff >** move the cursor from one difference to the next;
  `dataset close` ends that.
  With few signals their rows grow to fill the height of the view, up to six
  times the usual height; **fill** beside the Signal title turns that off,
  and the choice is kept.
  `configure wave` lays the view out: `-namecolwidth` and `-valuecolwidth`
  (the widths of the two columns), `-signalnamewidth` (0 for whole paths,
  else names alone), `-timelineunits` (the unit of the ruler),
  `-justifyvalue left | right`, `-rowmargin` (the height of the rows) and
  `-snapdistance` (a cursor set within that many points of a change of the
  signal goes to it). `WaveZoomFull` shows the whole run.
  A `wave.do` saved by ModelSim loads with `do`: its `WaveRestoreZoom` and
  `WaveRestoreCursors` set the view and the cursor. `wave zoom full | in |
  out | range <from> <to>`, `wave cursor time -time <t>`, `delete wave
  <signal>` and `write format wave <file>` work from scripts and the shell;
  the file written also keeps the `configure wave` layout, the cursor and
  the times shown.
- **Run**, **Run all**, **Continue**, **Step**, **Restart**, and **Break**, which stops a
  run that is going on.
  These, the zoom, edge, difference and Detach buttons are icons; the
  pointer held over one tells what it does.
- **Source** tab: the source files; a click left of a line sets or removes
  its breakpoint, and a run that stops shows the line where it is.

Every signal is recorded from time 0, with nothing to ask for before the run.
The changes go to a store on disk with an index in memory (`src/wave.rs`), of
which the window reads what it shows and no more: on NEORV32 (10 142 signals,
154 million changes in 2 ms) a view of the whole run or of a few clock cycles
is read in a few milliseconds at most, and the waves follow a run while it is
going on. The simulation only appends each change to a chunk of memory; a
thread of the store sorts the chunks into blocks. Recording costs about a
tenth of that run (48 s against 43 s without, where a VCD file of the same
signals took twice the time of the run).

A first version: bits and literals as they are, vectors in hexadecimal; the
store is for the session that wrote it, not a file to open later.
Checked on Linux under X11 with a software renderer; not on Windows, macOS or
Wayland. Without a display, `vsim` runs as with `-c`. `cargo build
--no-default-features` builds the command line alone.

### Scripts

`-do` takes a `.do` file or commands, in Tcl, as ModelSim does. A script can do
everything from compiling to running, so a script written for ModelSim is the
whole command line:

    vdbg vsim -c -do sim.do

    # sim.do
    onerror {quit -code 1}
    vlib work
    vcom -2008 counter.vhd
    vsim -c work.counter_tb
    foreach step {1 2 3} { run 20 ns }
    run -all
    quit

- Commands of the simulator: `vlib`, `vmap`, `vcom`, `vlog`, `vdel`, `vdir`, `vsim`,
  `run [-all | <time> [unit]]`, `vcd file <path>`, `echo`, `do <file>
  [arguments]` (`$1`, `$2`... and `$argc` in the file), `onerror {commands}`
  (`resume` goes on with the next command), `quietly`, `quit [-sim] [-code
  <n>]`, `restart` (the design again from time 0, with its breakpoints and
  `when`s), `onbreak {commands}` (run at each breakpoint), `onfinish exit`,
  `radix [<radix>]` (the radix of `examine` and of the window when none is
  given), `describe <signal>`, `find signals <pattern>`, `change <signal or
  variable> <value>` (a variable of the stopped process takes it at once), `batch_mode`. `log`, `view` and the like, which have nothing to
  do here, are accepted and do nothing; `checkpoint`, `restore`, `coverage`
  and `property` give a warning.
- Debugging: `examine [-binary | -hex | -octal | -decimal | -unsigned | -radix
  <r>] <signal>...` returns the values, `force [-freeze | -deposit] <signal>
  <value> [<time>] [, <value> <time>]... [-repeat <time>] [-cancel <time>]`
  and `noforce <signal>...` as in ModelSim, so `force clk 0 0, 1 5 ns -repeat
  10 ns` makes a clock and a design runs with no testbench. Values are `1010`,
  `16#A5`, `8'hA5`, a number or an enumeration literal; signals are named
  `/top/u1/sig`, `sim:/top/sig`, or from the top, `sig`. `$now` is the time in
  ns. A command of a script shows what it returns, so `examine count` alone
  prints the value and `quietly` hides it. The text `examine` returns was not compared with ModelSim's; `-drive` is
  taken as `-freeze`.
- `drivers <signal>...` lists the processes that assign a signal, and `readers
  <signal>...` those that wait on it, each with the place where it is written. The
  layout of the text is not ModelSim's.
- `when [-label <label>] {condition} {commands}` runs the commands each time
  the condition becomes true during a `run`; `stop` in them ends the run where
  it is, and the next `run` goes on from there. `when` alone lists them,
  `nowhen <label>` or `nowhen *` removes them. A condition is made of
  `signal = value`, `signal /= value`, `signal'event` or a signal alone (any
  change), joined by `and` and `or`: `{clk'event and clk = '1'}`, `{count =
  16#FF or err = '1'}`. No parentheses nor `$now` in a condition yet.
- `bp <file> <line>` sets a breakpoint on the statements of a line, VHDL or
  Verilog; `run` then stops before the statement, in the middle of the
  process, and says where. `examine` shows the values there, `step` runs one
  statement, `run -continue` goes on, `bd <file> <line>` removes the
  breakpoint, `bp` alone lists them. `step` goes into the subprograms and
  tasks that a statement calls, `step -over` runs through them; once the
  process waits, both stop at the next statement of any process.
  `tb` lists the calls that lead to the statement (`fact at file(16)`,
  innermost first, the process last). `examine` also takes the variables of
  a process (`/top/process/count`, or `count` alone for the process that
  stopped, where the locals and parameters of the subprogram it is in come
  first) and memories: `examine /top/ram` gives `{v0 v1 ...}`, `ram(5)` or
  `{ram[5]}` one element.
  A record or a small array is shown whole as `{a b c}`, a bit_vector or a
  string as one word (`1010`). A signal with two sources and no resolution
  function stops the load: `Nonresolved signal /top/s has multiple sources.`
  (signals of std_ulogic are not checked).
  Code that can stop at a breakpoint is slower (15% on NEORV32), so a design
  is compiled that way only when asked: by `vsim -debug` (`-novopt` and
  `-voptargs=+acc` of Questa do the same), or by the first `bp` or `step`
  when it comes before the first `run`, `force`, `when` and `vcd file`.
- Tcl: variables and arrays, `$env(NAME)`, `proc`, `if`, `for`, `foreach`,
  `while`, `switch`, `expr`, `catch`, `error`, `return`, `eval`, `uplevel`,
  `upvar`, `global`, `source`, lists (`list`, `lindex`, `lappend`, `lsort`,
  `lsearch`...), `string`, `format`, `regexp`, `regsub`, `split`, `join`,
  `array`, `dict`, `scan`, `info`, `file`, files (`open`, `gets`, `read`, `eof`, `puts`,
  `close`), `exec`, `pwd`, `cd`, `clock seconds`.
  The `tests/tcl_*.tcl` scripts print what tclsh 8.6 prints.
  Not there: namespaces, `seek`, `fconfigure`; regular
  expressions have the syntax of Rust's `regex`, close to Tcl's.
- A command that fails ends its script, and the process ends with code 1 once
  the standard input is read, unless `onerror` says otherwise.

The only files vdbg writes are the library directories, the `modelsim.ini`
line of `vmap`, and the VCD files you ask for. `vdel` and `clean` remove
vdbg's file from a library directory and then the directory if it is empty;
they never delete a file vdbg did not write.

Assertion and report messages follow ModelSim's transcript format
(`# ** Note: ...` then `#    Time: ...`). `vcd file` dumps every signal of
the design.

## What works

- Entities, architectures, generics, ports, component and entity
  instantiation, `for ... generate` and `if ... generate`, `block` with its
  generics and ports, guarded blocks and guarded assignments, guarded signals
  (`bus` and `register`) with `null` transactions and disconnection
  specifications (the whole driver of a process is disconnected, not single
  elements of a composite signal). `-g<name>=<value>` sets every generic of
  that name that no generic map sets, `-g/tb/dut/<name>=<value>` the one of an
  instance, and `-G` also replaces what a generic map gives. The value is of any
  type: numbers (`16#FF#`, `2.5`), `10ns`, enumeration literals,
  `true`, text for a string, `0101` for a vector.
- Configurations: a configuration unit as the top or instantiated, specifications in an
  architecture (`for u1 : c use entity work.e(a);`, `others`, `all`, `use open`,
  `use configuration`), nested block configurations, and bindings with a generic map
  and a port map of their own.
- A unit compiled again, from the same file or another, replaces the earlier one.
  A unit that used the earlier one and that the top does not need may stay out of
  date: its errors show only when a design that needs it is loaded.
  An assertion of severity failure during elaboration stops the load.
- Processes with sensitivity lists, `process (all)`, and `wait on / until /
  for`; concurrent, conditional and sequential signal assignments, with
  `after`, `transport` and several waveform elements; concurrent assertions.
- `if`, `case`, `for` and `while` loops, `exit`, `next`, variables, `assert`,
  `report`, `std.env.finish` and `stop`, `v := a when c else b`.
- User functions and procedures, in packages (with package bodies),
  architectures and processes: overloading, default and named parameters,
  unconstrained array parameters, signal and `inout` parameters, `wait` inside
  procedures. A call in a constant or in a bound (`clog2(DEPTH) - 1 downto 0`)
  is run at elaboration. An alias names a subprogram (`alias say is put [string]`), a
  procedure of a design may have the name of one of `textio` (`writeline(l)`), and
  a literal that two enumerations have (`true`) is the one of the parameter's type.
- OSVVM: its packages compile, and its three demonstration test benches
  (`AlertLog_Demo_Global`, `AlertLog_Demo_Hierarchy`, `Demo_Rand`) print what GHDL 4.1
  prints, random values included. `docs/osvvm-demos.sh` fetches OSVVM 2026.09, compiles
  its packages into the library `osvvm` in the order of its `osvvm.pro` and runs the
  three: `cargo install --path .` (or `VDBG=target/release/vdbg`), then
  `sh docs/osvvm-demos.sh`. Each demo takes 3 to 5 seconds to load.
  The ten test benches of OSVVM's UART verification component pass. Eight write the
  transcript file that GHDL writes; `Options1` and `Options2` have other times than
  GHDL's after a change of the baud rate (vdbg wakes `clk <= not clk after baud / 2`
  when `baud` changes, as the LRM says; GHDL does not). `sh docs/osvvm-uart.sh` fetches
  OsvvmLibraries 2026.09 and runs the ten. The test bench takes about 15 seconds to load.
  Of the 69 test benches of its AXI4 Stream component, the 68 compared with GHDL 4.1
  print the same result lines as GHDL does (each takes about 18 seconds, mostly to load).
  The 73 test benches of its AXI4 component, with OSVVM's memory model, do too (about
  40 seconds each, mostly to load); two print a time as `130 ns` where GHDL prints it in fs.
- Packages with generics (`package p is generic (...)`) and their instances
  (`package q is new work.p generic map (...)`), as design units and in a
  declarative part: each instance has its own constants, types and variables.
  A generic may be a type (`type element`) or a subprogram (`function match(...)
  return boolean`, also with `is <>`), given a user's or a built-in one.
- Types: enumerations, integers, `time` and the physical types of the design (`'image`
  writes them as a time), `real`, records, arrays (of scalars,
  arrays or records, also indexed by an enumeration type); record elements of an
  unconstrained type, sized where the record is used (`rec(data(7 downto 0))`);
  subtypes with a resolution function of the design, on a scalar, on the elements
  of an array or of a record, or on a record or an array as one value (when each
  process drives the whole of it); an aggregate as the target of a variable assignment
  (`(a, b) := v`);
  `std_logic_1164` (resolution with several drivers, logical operators,
  `rising_edge`, `falling_edge`), `numeric_std` (`+ - * / rem mod`,
  comparisons, `to_integer`, `to_unsigned`, `to_signed`, `resize`,
  `shift_left`, `shift_right`, `rotate_left`, `rotate_right`, on any width),
  the same on `std_logic_vector` with `numeric_std_unsigned`, on bits with
  `numeric_bit` and `numeric_bit_unsigned`, and the Synopsys packages
  `std_logic_arith`, `std_logic_unsigned` and `std_logic_signed`
  (`conv_integer`, `conv_unsigned`, `conv_signed`, `conv_std_logic_vector`,
  `ext`, `sxt`, `shl`, `shr`),
  the operators on every kind of vector (`and` to `xnor` and `not`, also with
  one bit and as reductions; `sll srl sla sra rol ror`; `< <= > >=`; the
  matching `?= ?/= ?< ?<= ?> ?>=`; `minimum`, `maximum`), `math_real`
  (all of it, `uniform` with the arithmetic of the package), `math_complex`
  (all of it: vdbg compiles the body that IEEE publishes, kept in `ieee/`,
  with a design that names the package), `fixed_pkg` and `float_pkg` the same
  way (arithmetic, comparisons, conversions, `to_string`, `from_string`,
  `READ` and `WRITE`), conversions between
  `bit` and `std_ulogic`, constants in packages.
- `std.textio`: a `line` is a pointer to a string (`new string'(...)`, `l.all`,
  `l'length`, `l(i)`, `deallocate`); text files (`file_open`, `file_close`, `endfile`, `readline`,
  `writeline`, also to `output`), `write`, `hwrite`, `read`, `hread` for
  characters, strings, integers, reals, booleans, times, bits and vectors; `tee`, `justify`,
  `write(f, text)` straight to a text file, a file declared in a package. Files that
  are not text (`file of integer`, of a record, of an array of any length) with `write(f, v)`,
  `read(f, v)` and `read(f, v, length)`; their layout is vdbg's own.
- Instances: generics and ports by name or position, expressions and literals
  as actuals, a port associated piece by piece (`d(7 downto 0) => a, d(8) => b`),
  ports connected to an element of a record or of an array.
- Selected assignments (`with ... select`), concurrent and in processes.
- Slices whose position is computed while the length is fixed
  (`word(i*8+7 downto i*8)`).
- Aggregates, slices, indexing (checked at run time), concatenation, bit
  string literals, `'event`, `'range`, `'length`, `'left`, `'right`, `'high`,
  `'low`, `'image`, `to_string`, `to_hstring` (their results are strings like any
  other: compared, sliced, passed on, kept in a constant or given to a generic).
- Arrays of several dimensions, operators that the design declares (`function "+"`).
- Protected types and shared variables (in packages, architectures and processes, and as
  parameters). Access types: `new`, `null`, `deallocate`, `.all`, records that point to
  each other through an incomplete type, strings and arrays sized by the code.
- Aliases of objects and types, deferred constants. The attributes of types (`'succ`,
  `'pred`, `'leftof`, `'rightof`, `'value`, `'ascending`, `'pos`, `'val`), of names
  (`'simple_name`, `'path_name`, `'instance_name`) and of signals (`'last_value`,
  `'last_event`, `'last_active`, `'active`, `'stable`, `'quiet`, `'driving_value`, and
  the signals `'delayed`, `'transaction`, `'stable` and `'quiet`). The attributes that the
  design declares (`attribute pin of clk : signal is 12;` read as `clk'pin`, also given to
  `others` or `all` of a class). `to_01`, `to_x01`, `to_x01z`, `to_ux01`,
  `is_x`, `std_match`, `find_leftmost`, `find_rightmost`, `to_bstring`, `to_ostring`,
  `to_string(real, digits)`, `to_string(time, unit)`.

The files in `tests/` exercise all of it. Their
transcripts are identical to GHDL 4.1's (same messages at the same simulation times); `cargo test` checks
that they stay so.

## Verilog

A subset of Verilog is simulated, alone or mixed with VHDL. A module
instantiated from VHDL has its ports connected to `std_logic` and
`std_logic_vector` signals and its parameters set by the generic map. An
entity instantiated from Verilog (by its name, ports and generics by name) has
its `std_logic` based ports connected to wires and its integer and boolean
generics set by the parameters; a port without a range takes that of its wire.

- modules with ports declared in the header or in the body, parameters (numbers and
  texts: `parameter FILE = "rom.hex"`, compared with `==`), `localparam`, `defparam` of an
  instance of the module, `wire`/`reg`/`logic`/`integer`/`time`, `supply0`/`supply1`, signed
  vectors, memories (`reg [7:0] mem [0:3]`), vectors and memories of several dimensions
  (`reg [3:0][7:0] p`, `reg [7:0] m [0:1][0:2]`), wires that are not declared but
  connected to an instance;
- real numbers: `real` and `realtime` variables, memories and parameters, arithmetic and
  comparisons, `$itor`, `$rtoi`, `$realtobits`, `$bitstoreal`, `$sqrt`, `$pow`, `$ln`,
  `$floor`, `$ceil`, the trigonometric functions, `$realtime`, delays that are real
  (`#(PERIOD/2)`), `%f`, `%e` and `%g` with a width and a precision;
- the gates `and`, `or`, `xor`, `nand`, `nor`, `xnor`, `buf` and `not`, with a delay too;
- `assign`, also with a delay (`assign #2 y = a;`), `always` with `@(posedge/negedge ...)`,
  `@(a or b)`, `@*`, `#delay`, `always_ff`, `always_comb`, `initial`;
- events (`event e; -> e; @(e)`), `fork` with `join`, `join_any` and `join_none` (each
  branch is a process made when the design is loaded), named blocks and `disable` of one
  from inside it;
- blocking and nonblocking assignments, also to bit and part selects
  (`[i]`, `[m:l]`, `[i +: w]`) and concatenations, and with a delay or an event inside
  (`a <= #1 b;`, `a = #2 b;`, `a = @(posedge clk) b;`); `if`, `case`/`casez`/`casex`,
  `for`, `while`, `repeat`, `forever`, `wait`;
- the operators, with X and Z and Verilog's width and sign rules; concatenation
  and replication; `$signed`, `$unsigned`, `$clog2`, `$time`;
- `$display`/`$write` with `%d %h %b %o %t %s %c %m`, `$finish`; `$monitor` (at the end
  of each time step where what it prints changed); `$fopen` to write or append,
  `$fdisplay`, `$fwrite`, `$fclose`; `$info`, `$warning`, `$error` and `$fatal`, which
  print the time and the place as a report of VHDL does and count as errors;
- module instances with connections and parameters by name or by position;
- `generate` with `if` and `for`; tasks and functions (expanded at each call);
- `` `define `` macros, with arguments too, `` `ifdef ``, and `` `include `` (next
  to the including file, then in the `+incdir+` directories; `vdbg run` parses
  each file as vfl does: the `include_dirs`, `defines` and `define_files` of
  `vfl.toml`, then the include directories and macros of the tool files that
  list it);
- functions in constant expressions (`localparam AW = log2(DEPTH);`), variables
  declared in a `begin ... end` block;
- `$readmemh`/`$readmemb`, `$test$plusargs`, `$value$plusargs`, `$random` (the
  generator of IEEE 1364: the same numbers as other simulators), `$write`
  (the transcript shows a line once it is ended);
- names across the hierarchy, to read, assign or wait on: `dut.ready` from a
  testbench, `tb.limit` from an instance, `tb.dut.core.state` from the top, and into
  generate blocks: `gen[2].u.state`, `block.name`.

From SystemVerilog, in `.sv` files, what RTL usually needs:

- packages with constants, types and functions, `import pkg::*;`,
  `import pkg::name;` and `pkg::name` (compile a package before what uses it);
- `typedef`, `enum` (its members are constants), packed `struct` with
  `item.member` to read and assign, `logic`, `bit`, `int`, `byte`, `shortint`,
  `longint` (types of two states start at 0);
- `always_ff`, `always_comb`, `always_latch`, `unique`/`priority case`;
- `'0`, `'1`, `'x`, `'z`, casts (`word_t'(x)`, `8'(x)`, `int'(x)`,
  `signed'(x)`), `inside`, `$bits`;
- `i++`, `i--`, `a += b` and the like, `for (int i = 0; ...)`, `break`,
  `continue`, `return`;
- `.*` and `.name` port connections;
- `assert (condition) ... else ...;`, which reports an error when it has no `else`;
- `string` variables, arguments and results of up to 256 characters, compared with `==`,
  `$sformatf`, `$sformat` and `$swrite`.

Nonblocking assignments take effect once everything that blocking and
continuous assignments wake has run, as Verilog orders them: a clock made from
another one (`assign gated = clk & en;`) still reads what the registers held
before the edge. In a `.v` file, the initial value of a variable (`reg clk = 0;`)
is an event at time 0; in a `.sv` file it is not.

`tests/verilog.v`, `tests/verilog_gen.v`, `tests/verilog_inc.v`,
`tests/verilog_hier.v`, `tests/verilog_sys.v`, `tests/verilog_more.v`, `tests/verilog_real.v`,
and `fork_tb` and `string_tb` of `tests/sv_more.sv` give the same `$display` lines as Icarus Verilog 12.
`tests/sv_basic.sv` gives the same lines as Verilator 5.020 (which has two
states only: where vdbg prints `x`, Verilator prints 0, and the test avoids it).

### A real design: PicoRV32

The [PicoRV32](https://github.com/YosysHQ/picorv32) RISC-V processor (3000
lines of Verilog) runs its `testbench_ez.v`, with the default parameters and
with the multiplier, the divider, interrupts, compressed instructions and the
two-cycle ALU switched on. Against Icarus Verilog 12, the 272 lines the
testbench prints are identical, and so are the 223 signals that both waveform
files hold, at every time after 0 except the one where `$finish` is called
(Icarus finishes that time step, vdbg stops at once). 200 000 clock cycles
take 2.3 s (Icarus: 3.2 s).

### A real design: NERV

[NERV](https://github.com/YosysHQ/nerv), a RISC-V processor in 1300 lines of
SystemVerilog with its control and status registers written with macros, runs
its testbench and firmware ("Hello World!", then an `ebreak`). Against Icarus
Verilog 12, with and without the random stalls of the testbench (`$random`),
the text is identical and so are the 549 signals that both waveform files
hold, at every time except the one where `$finish` is called. One change was
needed for the comparison: an `always @*` whose inputs never change after time
0 became an `always_comb`. Whether such a block runs at time 0 is a race in
Verilog: Icarus does not run it and the processor traps after 37 cycles; vdbg
and Verilator run it.

Not yet: interfaces, classes, concurrent assertions (`assert property`), the methods of
a `string` (`len`, `substr`) and the concatenation of two, files opened to read, unpacked structs,
unions, arrays of structs, variables in a package, `inside` with unknown bits (gives 0
where the standard gives `x`), recursive tasks and functions, names into VHDL (a signal
of an entity), arithmetic on a text held by a parameter, a `defparam` deeper than an
instance of the module, strengths and pulls, `$strobe` at the end of the time step (it
prints at once), `$monitoroff`, a `fork` branch started again while it still runs. One
`` `timescale `` serves the whole design.

## A real design: NEORV32

The [NEORV32](https://github.com/stnolting/neorv32) RISC-V processor (61 files,
two cores, all extensions of its default testbench) runs: over the first 2 ms
of simulated time the messages and their times are the same as GHDL's, the
59160 lines its trace logger writes are the same byte for byte, and so are the
3329 signals that both simulators write to a VCD file over the first 52 us
(trace logger off for that one, `-gTRACE_SIMLOG_EN=false`).

1 ms takes vdbg 19 s where GHDL 4.1 (mcode) needs 76 s on the same machine; see
[benchmarks](docs/benchmarks.md) and `bench/run.sh` to measure it again. No comparison with
ModelSim/Questa has been made yet.

## Not supported yet

Anything else is refused with an error that names the construct and its line;
nothing is silently ignored. The main gaps, in the order planned:

1. Aggregates with named choices other than `(others => x)` and `(l to r => x)`,
   and signals, on arrays whose length is only known when the simulation runs
   (slices, variables, parameters, results, every operator and `&` work, inside
   subprograms); a slice or the range of an array made
   by `new` with a descending range that the type leaves open (the rest works).
2. In a subprogram that calls itself to a depth that only the running code
   decides: a `wait`, signal parameters.
3. A protected object declared
   in a subprogram is one object for all its calls.
4. In generic packages: a type or a subprogram given to a generic by position (by
   name works); an operator given as `"="` where no function of that name is declared; a
   name that two instances of one package give, in a file that uses both, must be written
   with the instance (`inst.name`).
5. The rest of Verilog and SystemVerilog (see "Verilog").
6. The window: waveform files to open later, a tree of scopes.

Known shortcuts are marked `shortcut:` in the code, each with the condition
under which it must be replaced. The ones a user can meet:

- A subprogram's body is compiled at each call, which is fast to run. One
  that calls itself to a depth decided by the running code is compiled
  apart and called; the depth is limited by 4 MB of stack. So are the calls of a
  process once it has grown past 20 000 instructions, when the subprogram does not
  wait, takes no signal and gives no array of open bounds: a design with deep call
  trees, as OSVVM, loads in seconds and not minutes.
- Memories (arrays of more than 64 vectors) are not in the VCD file.
- Integer arithmetic is done on 64 bits. A value is checked against the range
  of its subtype (`integer` is 32 bits wide) when it is assigned to a variable
  or a signal, converted, passed to an `in` parameter or given as an initial
  value, and the simulation stops with `(vsim-3421) Value ... is out of range`.
  Not checked: an intermediate result, the elements of a composite value
  assigned as a whole, the value a function returns, `out` parameters, and
  the ranges of enumeration and real subtypes.
- An object of a subtype with a range starts from the left bound of that
  range: a signal of type `X01` starts at 'X' (GHDL 4.1 starts it at 'U').
- A port associated piece by piece is copied through a delta cycle.
- `real'image` prints in the `%e` form; not checked against Questa.
- A slice with a computed position needs bounds written as the same
  expression plus or minus a number.
- An inertial assignment rejects every pulse scheduled earlier on the same
  driver; the LRM keeps a pulse that ends in the new value.
- A library stores source paths, and `vsim` re-analyzes them at start-up.
- Enumeration signals other than two-valued ones are dumped to the VCD as
  their position number.
- `time'image` prints in the largest unit that is exact (`45 ns`), as ModelSim
  does at a 1 ns resolution; there is no `-t` resolution option yet.

## AI usage disclosure

Most of the code, tests and documentation in this repository are written by Claude
(Anthropic's AI model, through Claude Code), under the direction of the maintainer, who sets
the design, reviews every change and decides what is merged. Contributions are held to the
same standard whoever or whatever wrote them: CI, tests and review.

## License

MIT or Apache-2.0, at your option.
