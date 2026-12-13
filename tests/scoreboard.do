vlib work
vcom -2008 $1/scoreboard.vhd
vsim -c sg1
run 5 ns
vsim -c sg2
run 5 ns
quit
