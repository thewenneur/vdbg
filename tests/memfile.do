# Memories filled from files and written to files: MIF, Intel HEX, ModelSim's own format,
# plain words. `$1` is the directory of the sources.
vlib work
vcom -2008 $1/locals.vhd
vlog $1/locals.v
vsim -c loc
mem load -infile $1/rom.mif ram
mem load -infile $1/rom.hex /loc/ram
examine -hex ram(0) ram(3) ram(4) ram(16) ram(19) ram(32) ram(35)
# What the design writes later goes over it, the rest stays.
run 10 ns
examine -hex ram(0) ram(5) ram(16) ram(35) ram(127)
mem save -outfile out.mti -startaddress 0 -endaddress 39 ram
mem save -outfile out.hex -format intelhex -startaddress 16 -endaddress 35 ram
mem save -outfile out.mif -format mif ram
mem load -infile out.mti -filldata ff -startaddress 0 -endaddress 47 ram
examine -hex ram(1) ram(39) ram(40) ram(47) ram(48)
mem load -infile out.hex -filldata 0 ram
mem load -infile out.mif ram
examine -hex ram(1) ram(16) ram(35) ram(40)
# Without a file: the words of a range, as the Memory tab changes one.
mem load -filldata 5a -startaddress 40 -endaddress 41 ram
examine -hex ram(39) ram(40) ram(41) ram(42)
mem load -filldata 200 -fillradix decimal -startaddress 42 -endaddress 42 ram
mem load -filldata 1x1 -fillradix binary -startaddress 43 -endaddress 43 ram
examine -hex ram(42)
examine -binary ram(43)
vsim -c locals_v
run -all
mem save -outfile v.hex -format hex mem
mem load -infile v.hex up
examine -hex mem up
mem load -infile nothing.hex mem
