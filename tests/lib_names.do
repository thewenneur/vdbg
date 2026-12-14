vlib lna
vlib lnb
vcom -2008 -work lna $1/lib_names_a.vhd
vcom -2008 -work lnb $1/lib_names_b.vhd
vsim -c lna.ln_top
run 1 ns
vsim -c lnb.ln_top
run 1 ns
vsim -c lna.ln_cfg
run 1 ns
vsim -c lnb.ln_cfg
run 1 ns
quit
