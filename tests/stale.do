# One command compiles two files, and the second compiles again a package that an entity
# of the first uses: each file is checked against what came before it, so both compile, and
# a top that does not use the entity that is now out of date loads. `$1` is the directory
# of the sources.
vlib work
vcom -2008 $1/stale_a.vhd $1/stale_b.vhd
vsim -c stale_tb
run 1 ns
quit
