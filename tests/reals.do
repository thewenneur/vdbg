vlib work
vcom -2008 $1/reals.vhd
vsim -c r
vcd file r.vcd
vcd add -r /*
run 1 ns
examine x
describe x
examine q.g
force x 7.25
run 2 ns
examine x
examine -decimal s
quit
