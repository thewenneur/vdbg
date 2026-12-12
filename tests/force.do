vlib work
vcom -2008 $1/counter.vhd
vsim -c counter
echo "before: clk=[examine clk] count=[examine /counter/count] now=$now" 
force clk 0 0, 1 5 ns -repeat 10 ns
force rst 1, 0 12 ns
force -freeze sim:/counter/en 1
run 30 ns
echo "t=$now count=[examine count] hex=[examine -hex count] dec=[examine -radix decimal count] uns=[examine -unsigned /counter/count] rst=[examine rst]"
run 40 ns
echo "t=$now count=[examine count] [examine -hex count clk]"
force count 16#F0
echo "forced: [examine count] [examine -radix unsigned count]"
run 20 ns
echo "t=$now still forced: [examine count]"
noforce count
run 20 ns
echo "t=$now released: [examine count]"
force en 0
run 30 ns
echo "t=$now en=0: [examine count]"
force -deposit count 00000011
echo "deposit: [examine count]"
force en 1 0, 0 15 ns -cancel 40 ns
run 100 ns
echo "t=$now [examine -decimal count]"
echo [catch {force count 12} msg] $msg
echo [catch {force nosuch 1} msg] $msg
echo [catch {examine nosuch} msg] $msg
quit
