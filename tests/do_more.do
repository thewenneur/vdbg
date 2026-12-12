echo "in do_more.do with $argc arguments: $1 $2"
quietly set quiet_value 12
puts "quiet_value is $quiet_value"
examine /counter_tb/clk
checkpoint state.chk
