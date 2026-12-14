vlib work
vcom -2008 $1/guarded_signals.vhd
vsim -c gs1
run 100 ns
vsim -c gs2
run 100 ns
vsim -c gs3
run 100 ns
quit
