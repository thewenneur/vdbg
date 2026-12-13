# `line` as a pointer to a string, `(x'range => v)`, and READ, WRITE and from_string of
# ieee.fixed_pkg and ieee.float_pkg. `$1` is the directory of the sources. The messages
# are those of GHDL 4.1 (which words the failed assertion of from_ostring its own way).
vlib work
vcom -2008 $1/lines.vhd
vsim -c ln1
run 100 ns
vsim -c ag1
run 100 ns
vsim -c ft1
run 100 ns
quit
