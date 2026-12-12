# numeric_std_unsigned, std_logic_arith with std_logic_unsigned and std_logic_signed,
# numeric_bit and numeric_bit_unsigned, and a clock edge on a bit. `$1` is the directory
# of the sources. The messages are those of GHDL 4.1.
vlib work
vcom -2008 $1/ieee_packages.vhd
vsim -c nu1
run 100 ns
vsim -c sa1
run 100 ns
vsim -c ss1
run 100 ns
vsim -c nb1
run 100 ns
vsim -c nbu1
run 100 ns
vsim -c nb2
run 100 ns
quit
