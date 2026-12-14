vlib work
vcom -2008 $1/user_attributes.vhd
vsim -c ua1
run 10 ns
vsim -c ua2
run 10 ns
quit
