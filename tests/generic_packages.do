# Packages with generics: instances as design units and in an architecture, each with its
# own constants, types and shared variables; names through `use` and with the instance
# written. `$1` is the directory of the sources. The messages are those of GHDL 4.1.
vlib work
vcom -2008 $1/generic_packages.vhd
vsim -c gp1
run 100 ns
vsim -c gq1
run 100 ns
quit
