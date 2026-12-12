# A script as written for ModelSim: compile, load, run. `$1` is the directory of the sources.
onerror {quit -code 3}
if {[file exists work]} { vdel -all }
vlib work
vcom -2008 $1/counter.vhd
vsim -c work.counter_tb
set limit 3
for {set i 0} {$i < $limit} {incr i} {
    run 20 ns
    echo "step $i done"
}
proc finish_up {msg} {
    puts "finishing: $msg"
    run -all
}
finish_up [string toupper "last part"]
do $1/do_more.do alpha beta
onerror {resume}
no_such_command
echo "resumed after an error"
onerror {quit -code 3}
run -all
quit -sim
run 1 ns
echo "not reached"
