vlib work
vcom -2008 $1/entity_parts.vhd
vsim -c ep1
run 2 ns
vsim -c ep2
run 2 ns
quit
