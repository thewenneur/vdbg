# A unit compiled again from another file replaces the first one: the last compilation
# wins, as in ModelSim. `$1` is the directory of the sources.
vlib work
vcom -2008 $1/recompile_a.vhd
vsim -c rtop
run 1 ns
vcom -2008 $1/recompile_b.vhd
vsim -c rtop
run 1 ns
vcom -2008 $1/recompile_a.vhd
vsim -c rtop
run 1 ns
quit
