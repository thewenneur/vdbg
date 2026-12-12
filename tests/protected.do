# Protected types (as shared variables of a package and of an architecture, as process
# variables and as parameters), shared variables, and access types: `new`, `null`,
# `deallocate`, linked records, strings and arrays sized by the code. `$1` is the
# directory of the sources. The messages are those of GHDL 4.1 (with -frelaxed for the
# shared variable of a plain type).
vlib work
vcom -2008 $1/protected.vhd
vsim -c prot2
run 100 ns
vsim -c shared1
run 100 ns
vsim -c acc1
run 100 ns
vsim -c acc2
run 100 ns
vsim -c queue1
run 100 ns
quit
