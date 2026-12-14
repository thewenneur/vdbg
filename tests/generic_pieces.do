vlib work
vcom -93 $1/generic_pieces.vhd
vsim -c gp
run 1 ns
examine /gp/u/ok
quit
