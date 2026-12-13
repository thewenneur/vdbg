# Ways of writing that OSVVM uses: `$1` is the directory of the sources. The messages are
# those of GHDL 4.1.
vlib work
vcom -2008 $1/osvvm_ways.vhd
vsim -c ways_tb
run 10 ns
vsim -c pv1
run 10 ns
vsim -c lv1
run 10 ns
vsim -c lv2
run 10 ns
quit
