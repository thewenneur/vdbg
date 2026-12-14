vlib work
vcom -2008 $1/expanded_names.vhd
vsim -c en1
run 10 ns
quit
