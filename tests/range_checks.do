vlib work
vcom -2008 $1/range_checks.vhd
vsim -c rc0
run 10 ns
vsim -c rc1
run 100 ns
quit
