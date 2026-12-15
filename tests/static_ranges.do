onerror {resume}
vlib work
vcom -93 $1/static_ranges.vhd
vsim -c sr1
vsim -c sr2
quit
