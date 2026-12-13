# The fixed and floating point packages of IEEE: vdbg compiles their bodies with the
# design. `$1` is the directory of the sources. The messages are those of GHDL 4.1.
vlib work
vcom -2008 $1/fixed_float.vhd
vsim -c fx1
run 100 ns
vsim -c fl1
run 100 ns
quit
