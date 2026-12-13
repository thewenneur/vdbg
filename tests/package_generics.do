# Generic packages with generics that are types and subprograms: `$1` is the directory of
# the sources. The messages are those of GHDL 4.1.
vlib work
vcom -2008 $1/package_generics.vhd
vsim -c tg1
run 10 ns
vsim -c sb1
run 10 ns
quit
