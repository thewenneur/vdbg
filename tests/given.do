# `-g` reaches every generic of that name that no generic map sets, or the one of an
# instance by its path; `-G` also replaces what a generic map gives. A port sized by the
# generic follows. As documented for ModelSim; not compared with it (the path names match GHDL). `$1` is the directory
# of the sources.
vlib work
vcom -2008 $1/given.vhd
vsim -c -gW=8 gtop
run 1 ns
vsim -c -g/gtop/u1/W=3 -gNAME=zz gtop
run 1 ns
vsim -c -GW=4 gtop
run 1 ns
vsim -c -G/gtop/u2/W=6 -gW=1 gtop
run 1 ns
quit
