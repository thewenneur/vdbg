# Arrays of several dimensions (indexing, aggregates, 'range(n), unconstrained ones as
# parameters) and operators that the design declares, also called by name. `$1` is the
# directory of the sources. The messages are those of GHDL 4.1.
vlib work
vcom -2008 $1/dimensions.vhd
vsim -c mat1
run -all
vsim -c mat2
run -all
vsim -c op1
run -all
quit
