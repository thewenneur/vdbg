# vdbg

A compiled VHDL simulator and debugger in Rust, meant as an open-source
replacement for ModelSim/Questa: the same commands for scripts and CI, and
(later) a GUI for debugging.

vdbg parses and resolves names with [vfl](https://github.com/thewenneur/vhdl-fmt-lint),
elaborates the design, compiles every process to native code with
[Cranelift](https://cranelift.dev), and runs it on an event-driven kernel.

**Status: early.** The pipeline works end to end on a subset of VHDL. It does
not run real projects yet; see "Not supported yet".

## Usage

    cargo build --release
    alias vdbg=target/release/vdbg

    vdbg vlib work
    vdbg vcom -2008 tests/counter.vhd
    vdbg vsim -c -do "vcd file wave.vcd; run -all; quit" counter_tb

A link to the binary named `vlib`, `vmap`, `vcom`, `vsim` or `vdel` runs that command,
so existing scripts work unchanged.

| Command | Supported |
|---|---|
| `vlib <lib>` | creates the library directory |
| `vmap <lib> <dir>` | writes the mapping to `modelsim.ini` |
| `vcom [-work <lib>] [-93\|-2008\|-2019] <files>` | syntax and name errors are reported as `** Error: file(line): ...`; the default standard is 2008 |
| `vdel -all [-lib <lib>]` | deletes a library |
| `vdbg clean` | deletes every library: `work` and those mapped in `modelsim.ini` |
| `vsim -c [-do <commands or file>] [-g<name>=<value>] <top>` | commands: `run [-all \| <time> [unit]]`, `vcd file <path>`, `echo`, `quit [-code <n>]`; without `-do`, commands are read from standard input |

The only files vdbg writes are the library directories, the `modelsim.ini`
line of `vmap`, and the VCD files you ask for. `vdel` and `clean` remove
vdbg's file from a library directory and then the directory if it is empty;
they never delete a file vdbg did not write.

Assertion and report messages follow ModelSim's transcript format
(`# ** Note: ...` then `#    Time: ...`). `vcd file` dumps every signal of
the design.

## What works

- Entities, architectures, generics, ports, component and entity
  instantiation, `for ... generate` and `if ... generate`.
- Processes with sensitivity lists, `process (all)`, and `wait on / until /
  for`; concurrent, conditional and sequential signal assignments, with
  `after`, `transport` and several waveform elements; concurrent assertions.
- `if`, `case`, `for` and `while` loops, `exit`, `next`, variables, `assert`,
  `report`, `std.env.finish` and `stop`.
- User functions and procedures, in packages (with package bodies),
  architectures and processes: overloading, default and named parameters,
  unconstrained array parameters, signal and `inout` parameters, `wait` inside
  procedures. A call in a constant or in a bound (`clog2(DEPTH) - 1 downto 0`)
  is run at elaboration.
- Types: enumerations, integers, `time`, records, arrays (of scalars, arrays or
  records, also indexed by an enumeration type);
  `std_logic_1164` (resolution with several drivers, logical operators,
  `rising_edge`, `falling_edge`), `numeric_std` (`+ - * / rem mod`,
  comparisons, `to_integer`, `to_unsigned`, `to_signed`, `resize`,
  `shift_left`, `shift_right`, `rotate_left`, `rotate_right`), constants in
  packages.
- Selected assignments (`with ... select`), concurrent and in processes.
- Slices whose position is computed while the length is fixed
  (`word(i*8+7 downto i*8)`).
- Aggregates, slices, indexing (checked at run time), concatenation, bit
  string literals, `'event`, `'range`, `'length`, `'left`, `'right`, `'high`,
  `'low`, `'image`, `to_string`, `to_hstring`.

`tests/features.vhd`, `tests/subprograms.vhd` and `tests/records.vhd` exercise all of it. Their
transcripts are identical to GHDL 4.1's (same messages at the same simulation times); `cargo test` checks
that they stay so.

## Not supported yet

Anything else is refused with an error that names the construct and its line;
nothing is silently ignored. The main gaps, in the order planned:

1. `real`, access and file types, `textio`, multi-dimensional arrays, record
   elements of an unconstrained type.
2. Recursive subprograms, user-defined operators, functions whose result
   length differs from one `return` to another.
3. `block`, configurations, aliases, deferred constants,
   shared variables.
4. The rest of the IEEE packages (`math_real`, `numeric_std_unsigned`,
   `std_logic_arith`, fixed and floating point).
5. Verilog and SystemVerilog, and mixed-language designs.
6. Tcl (`.do` scripts with variables or control flow), `force`, `examine`,
   breakpoints, and the GUI.

Known shortcuts are marked `shortcut:` in the code, each with the condition
under which it must be replaced. The ones a user can meet:

- `numeric_std` operands are limited to 127 bits.
- A subprogram's body is compiled at each call, which is fast to run but
  rules out recursion.
- A record signal is not written to the VCD file, and its `std_logic` elements
  are not resolved between several drivers.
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
