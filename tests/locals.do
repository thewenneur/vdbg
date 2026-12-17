# At a break: the variables and parameters of the stopped process by `examine`, the calls
# that lead there by `tb` (expanded calls and a function that calls itself), and memories
# by element. `$1` is the directory of the sources.
vlib work
vcom -2008 $1/locals.vhd
vlog $1/locals.v
vsim -c -debug loc
bp locals.vhd 21
run 5 ns
tb
# The local `acc` (not assigned yet) and the parameters of `scale`.
examine acc x by
examine /loc/main/count word -hex /loc/main/word p.lo
step
step
step
step
step
# In `fact`, called by itself, called by `scale`.
tb
bd locals.vhd 21
bp locals.vhd 39
run -continue
examine count /loc/main/p.hi flag
examine /loc/ram(5) -hex ram(127) /loc/ram(0)
mem list
mem display -startaddress 4 -endaddress 6 -format hex ram
vsim -c locals_v
run -all
examine -hex /locals_v/mem {mem[2]} /locals_v/up up(3) {up[1]}
# `change` gives a variable of the stopped process a value, kept by the code that follows.
vsim -c -debug loc
bp locals.vhd 35
run 5 ns
change count 100
change word 16#3C#
examine count word
run 5 ns
examine -hex /loc/ram(5)
examine nothing
