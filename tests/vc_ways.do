vlib work
vcom -2008 $1/vc_ways.vhd
vsim -c ps1
run 10 ns
examine /sigpkg/flag
vsim -c st1
run 10 ns
vsim -c nd1
run 1 ns
vsim -c nd2
run 2 ns
vsim -c sp1
run 1 ns
vsim -c al1
run 2 ns
vsim -c sv1
run 1 ns
vsim -c li1
run 1 ns
vsim -c sl1
run 1 ns
vsim -c cd1
run 1 ns
quit
