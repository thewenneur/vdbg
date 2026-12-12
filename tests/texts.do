# Texts whose length the simulation computes, used as ordinary strings ('image, to_string,
# text parameters, constants, generics), bounds of concatenations, `uniform` and the rest of
# math_real, and a port connected by pieces under a generic left to its default.
# `$1` is the directory of the sources. The messages are those of GHDL 4.1, which prints a
# time in fs where ModelSim and vdbg print `2 ns`.
vlib work
vcom -2008 $1/texts.vhd
vsim -c txt
run -all
vsim -c lo
run -all
vsim -c fw
run -all
vsim -c fv
run -all
vsim -c mr
run -all
vsim -c pc
run -all
