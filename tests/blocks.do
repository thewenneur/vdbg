# Block statements with generics and ports of their own, and guarded blocks: the signal
# GUARD, guarded assignments, a guard that names the guard of the outer block. `$1` is
# the directory of the sources. The messages are those of GHDL 4.1.
vlib work
vcom -2008 $1/blocks.vhd
vsim -c blk1
run 100 ns
quit
