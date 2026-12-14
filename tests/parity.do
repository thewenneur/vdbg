vlib work
# The script knows its own name, and a `*` names files as a shell would.
set SRC [file dirname [info script]]
puts [file tail [info script]]/[expr {$SRC eq $1}]/[llength [glob $SRC/counter*.vhd]]
vcom -2008 $SRC/count*.vhd
vsim -c -debug -wlf all.waves counter_tb
# What a wave.do saved by ModelSim holds: nothing of it stops a script.
onerror {resume}
quietly WaveActivateNextPane {} 0
add wave -noupdate -radix hexadecimal /counter_tb/dut/cnt
TreeUpdate [SetDefaultTree]
WaveRestoreCursors {{Cursor 1} {50 ns} 0}
quietly wave cursor active 1
configure wave -namecolwidth 150
update
WaveRestoreZoom {0 ns} {100 ns}
WaveZoomFull
configure wave -signalnamewidth 1 -timelineunits ns -justifyvalue left -rowmargin 4 -snapdistance 10
wave zoom range 10ns 20ns
wave zoom full
delete wave /counter_tb/dut/cnt
write format wave -window .main_pane.wave.interior.cs.body.pw.wf wave.do
echo "batch_mode=[batch_mode] radix=[radix]"
run 30 ns
radix -hexadecimal
echo "radix=[radix] cnt=[examine /counter_tb/dut/cnt] bin=[examine -binary /counter_tb/dut/cnt]"
radix symbolic
describe /counter_tb/dut/cnt clk
echo "saved: [catch {dataset save sim saved.waves}]"
echo "found: [find signals /counter_tb/dut/c*]"
change /counter_tb/dut/cnt 1010
echo "changed: [examine /counter_tb/dut/cnt]"
echo [catch {wave zoom range 20ns 10ns} msg] $msg
onbreak {echo "onbreak: at $now, cnt=[examine /counter_tb/dut/cnt]"}
bp $1/counter.vhd 62
run 300 ns
bd $1/counter.vhd 62
run -all
echo "the events ended: the script goes on"
vcom -2008 $1/records.vhd
vsim -c records
onfinish exit
run -all
echo "not reached"
