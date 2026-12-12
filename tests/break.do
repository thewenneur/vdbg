# `bp`, `bd`, `step`, `run -continue` on the counter and its testbench. `$1` is the directory
# of the sources.
vlib work
vcom -2008 $1/counter.vhd
vsim -c counter_tb
bp counter.vhd 24
bp $1/counter.vhd 22
bp
run 100 ns
echo "at $now: cnt=[examine -decimal /counter_tb/dut/cnt] rst=[examine /counter_tb/rst]"
bd counter.vhd 22
run -continue
echo "at $now: cnt=[examine -decimal /counter_tb/dut/cnt]"
run -continue
echo "at $now: cnt=[examine -decimal /counter_tb/dut/cnt]"
step
step
step
echo "at $now after three steps"
bd counter.vhd 24
bp
run 20 ns
echo "at $now: cnt=[examine -decimal /counter_tb/dut/cnt]"
echo [catch {bp counter.vhd 2} msg] $msg
echo [catch {bp nosuch.vhd 24} msg] $msg
bp counter.vhd 62
run 30 ns
restart -f
echo "restarted: now $now, cnt=[examine /counter_tb/dut/cnt]"
bp
run -all
quit -sim
echo "unloaded at a breakpoint"
quit
