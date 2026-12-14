vlib work
vcom -2008 $1/type_forms.vhd
vsim -c tf1
run 10 ns
vsim -c tf2
run 10 ns
vsim -c tf3
run 10 ns
quit
