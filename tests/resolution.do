# Resolution functions written in the design, as OSVVM's barriers and transaction records
# use them, and other ways of its verification components: `$1` is the directory of the
# sources. The messages are those of GHDL 4.1.
vlib work
vcom -2008 $1/resolution.vhd
vsim -c rs1
run 100 ns
vsim -c rs2
run 100 ns
vsim -c rs3
run 10 ns
vsim -c rs4
run 10 ns
vsim -c rs5
run 66 ns
vsim -c rs6
run 5 ns
quit
