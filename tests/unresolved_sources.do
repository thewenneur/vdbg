vlib work
vcom -2008 $1/unresolved_sources.vhd
vsim -c us1
examine s bv str l p
run 1 ns
examine /us1/s s(2) p.l
vsim -c us2
run 1 ns
quit
