# Values for generics of every type on the command line, and what open-logic needed:
# reduce functions, ranges of integer types, element constraints, blocks, slices by subtype,
# and an `if` on a generic whose other branch does not fit. `$1` is the directory of the sources.
# Apart from `gen` (GHDL takes fewer kinds of values), the messages are those of GHDL 4.1.
vlib work
vcom -2008 $1/generics.vhd
vsim -c -gwidth=16#1F# -gname=hello -gratio=2.5 -gdelay=3ns -gmask=10100101 -gpoly=100101 -glevel=1 -gflag=true -gmode=warning -gcode=1001 -gletter=z gen
run -all
vsim -c red
run -all
vsim -c rng
run -all
vsim -c el
run -all
vsim -c blk
run -all
examine /blk/b_pl/stage
vsim -c fold
run -all
vsim -c -gmode=narrow fold
run -all
vsim -c -gnone=1 fold
