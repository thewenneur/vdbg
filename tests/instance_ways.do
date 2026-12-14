vlib work
vcom -2008 $1/instance_ways.vhd
vsim -c iw1
run 10 ns
vsim -c iw2
run 10 ns
quit
