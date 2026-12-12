# `step` goes into the subprograms a statement calls, `step -over` runs through them.
# `$1` is the directory of the sources.
vlib work
vcom -2008 $1/deep.vhd
vsim -c -debug deep
bp deep.vhd 92
run 2 ns
# Through `hanoi`, which calls itself 62 times.
step -over
step -over
step -over
# Into `even`, then out of it: back in the process, not in `odd` that the same line calls.
step -over
step
step
step -over
step -over
echo [catch {step -into} msg] $msg
quit -sim
vlog $1/verilog_gen.v
vsim -c -debug gen_tb
bp verilog_gen.v 72
run 10
# The line holds a delay, then a call of the task `show`: through it.
run -continue
step -over
bd verilog_gen.v 72
bp verilog_gen.v 76
run -continue
run -continue
# Into the task, and out of it.
step
step -over
step -over
quit
