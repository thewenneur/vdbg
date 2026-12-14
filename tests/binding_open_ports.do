vlib work
vcom -93 $1/binding_open_ports.vhd
vsim -c bop1
run 2 ns
examine /bop1/u1/q
examine /bop1/u1/a
quit
