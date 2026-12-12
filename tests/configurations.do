# Configurations: a configuration unit as the top, specifications in an architecture
# (`for u1 : c use entity ...`), `others` and `all`, nested block configurations through
# a generate, `use configuration`, a configuration instantiated, and bindings with a
# generic map and a port map of their own. `$1` is the directory of the sources. The
# messages are those of GHDL 4.1.
vlib work
vcom -2008 $1/configurations.vhd
vsim -c ctop
run 10 ns
vsim -c c1
run 10 ns
vsim -c c2
run 10 ns
vsim -c ctop2
run 10 ns
vsim -c c3
run 10 ns
vsim -c c4
run 10 ns
vsim -c dtop
run 10 ns
vsim -c d1
run 10 ns
quit
