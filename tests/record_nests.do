vlib work
vcom -2008 $1/record_nests.vhd
vsim -c nr1
run 10 ns
vsim -c ra1
run 2 ns
vsim -c dm1
run 2 ns
vsim -c ow1
run 100 ns
vsim -c ow2
run 100 ns
quit
