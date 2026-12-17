# Changelog

## 0.1.0

First release.

- **Simulator**: VHDL-93, 2002, 2008 and 2019 features used by real designs, Verilog-2005 and
  the RTL subset of SystemVerilog, in one design and across languages. Every process is
  compiled to native code with Cranelift, on every core at load; the kernel follows the VHDL
  and Verilog scheduling rules. Runs NEORV32, PicoRV32, NERV, the OSVVM libraries and
  open-logic; 1603 of the 1608 compliant tests of the Billowitch VHDL-93 suite pass.
- **ModelSim/Questa commands**: `vlib`, `vmap`, `vcom`, `vlog`, `vsim`, `vdel` with their
  usual options, `modelsim.ini`, and `.do` scripts in a Tcl interpreter of its own:
  `run`, `force`, `examine`, `when`, breakpoints, `step`, `restart`, `add wave`,
  `vcd`. Not yet: `checkpoint`, `restore` and `coverage`, which give a warning. A link to the binary named `vsim` (or another
  command) runs that command, for existing scripts.
- **Own commands**: `vdbg run <top>` loads a vfl project with nothing to compile first;
  `vdbg test` runs every testbench of the project in parallel, with JUnit output, timeouts
  and the `@req` requirements the testbenches verify; `vdbg check` checks the whole project
  without simulating; `vdbg clean` removes every file vdbg wrote.
- **Window** (`vsim` without `-c`): waveforms, source with breakpoints, locals and call
  stack, memories, block diagrams and data flow from vfl, a Tcl shell, Questa `wave.do` files.
- **Vendor libraries**: Intel's `altera_mf` and other simulation models found in a Quartus
  installation or compiled here.
- Builds for Linux, Windows and macOS; [benchmarks](docs/benchmarks.md) against GHDL and
  Icarus Verilog.
