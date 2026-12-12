# Deferred constants, aliases, the standard functions and the attributes of types, names and
# signals that were refused before ('stable, 'delayed, 'last_value, 'transaction...).
# `$1` is the directory of the sources. The messages are those of GHDL 4.1, but for the
# time format and for 'quiet(2 ns) at 15 ns in `sig2`: a transaction came 1 ns before, so
# vdbg says false as the standard does, where GHDL says true.
vlib work
vcom -2008 $1/attributes.vhd
vsim -c alias1
run -all
vsim -c defer
run -all
vsim -c attr1
run -all
vsim -c fn1
run -all
vsim -c names1
run -all
vsim -c sigattr
run -all
vsim -c sig2
run 30 ns
quit
