# `S'stable(t)` and `S'quiet(t)` are signals: a process waits on them, by `wait on`, a
# sensitivity list, `wait until`, or by reading one in a concurrent assignment. `$1` is
# the directory of the sources. The messages are those of GHDL 4.1; within one cycle
# their order differs, as the processes of a cycle run in an order that the standard
# leaves open.
vlib work
vcom -2008 $1/stable.vhd
vsim -c st1
run 100 ns
quit
