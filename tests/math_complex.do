# ieee.math_complex: vdbg compiles the body of IEEE with the design. `$1` is the directory
# of the sources. The messages are those of GHDL 4.1.
vlib work
vcom -2008 $1/math_complex.vhd
vsim -c mc1
run 100 ns
quit
