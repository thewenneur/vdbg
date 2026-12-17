# Benchmarks

`bench/run.sh [vdbg binary] [work folder]` clones two open-source processors at fixed
commits, times vdbg on them, and times GHDL or Icarus Verilog on the same runs when they
are installed. It prints the table below in Markdown.

Measured on 2026-12-17 on a 4-core Intel Xeon at 2.10 GHz (a cloud container), vdbg built
with `cargo build --release`, GHDL 4.1.0 with its mcode back end and Icarus Verilog 12.0 from
Ubuntu 24.04. Wall-clock time, loading included.

| Design | Run | vdbg | Reference |
| --- | --- | --- | --- |
| NEORV32 | run 0 ns | 1.2 s | 0.4 s (GHDL 4.1.0) |
| NEORV32 | run 1 ms | 19.3 s | 76.0 s (GHDL 4.1.0) |
| PicoRV32 | run -all | 1.5 s | 0.2 s (Icarus 12.0) |

- **NEORV32** ([stnolting/neorv32](https://github.com/stnolting/neorv32) at `2fc2672`): the
  processor's own VHDL-2008 testbench, which runs a program and writes an instruction trace.
  vdbg simulates it about 4 times faster than GHDL's mcode back end. Its outputs (transcript,
  trace and UART logs) match GHDL's.
- **PicoRV32** ([YosysHQ/picorv32](https://github.com/YosysHQ/picorv32) at `ef203c2`):
  `testbench_ez.v`, a short Verilog run. vdbg spends nearly all its time compiling the design
  to machine code before the run; Icarus interprets and starts at once.

Loading a design costs vdbg a second or two: it compiles every process with Cranelift, on
every core. That cost is paid once per run, so vdbg gains on long simulations and loses on
very short ones.

Not measured here: ModelSim and Questa, which cannot be installed in this container. Run the
same NEORV32 commands there to compare: `vcom -2008 -work neorv32 <files>`, then
`vsim -c -do "run 1 ms; quit" neorv32.neorv32_tb`.
