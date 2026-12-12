# Every operator on every kind of vector: logic, shifts and order on bit_vector, the six
# shifts on std_logic_vector, unsigned and signed, a vector with one bit, the matching
# operators, maximum and minimum (`ops`); the same on vectors whose size the running code
# decides (`dyn`); numeric_std on 128 to 400 bits (`wide`).
# `$1` is the directory of the sources. The messages are those of GHDL 4.1.
vlib work
vcom -2008 $1/operators.vhd
vsim -c ops
run -all
vsim -c dyn
run -all
vsim -c wide
run -all
