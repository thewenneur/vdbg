vlib work
vcom -2008 $1/text_values.vhd
vsim -c tv1
run 1 ns
vsim -c tv2
run 1 ns
quit
