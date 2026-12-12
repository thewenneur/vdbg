# An assertion of severity failure in what elaboration computes stops the load, as in
# ModelSim. `$1` is the directory of the sources.
vlib work
vcom -2008 $1/failure_load.vhd
vsim -c -gW=3 ftop
run 1 ns
vsim -c ftop
run 1 ns
quit
