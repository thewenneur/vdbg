# `when`, `nowhen`, `stop` on the counter with no testbench. `$1` is the directory of the sources.
vlib work
vcom -2008 $1/counter.vhd
vsim -c counter
quietly force clk 0 0, 1 5 ns -repeat 10 ns
quietly force rst 1, 0 12 ns
quietly force en 1
quietly set edges 0
when -label edge {clk'event and clk = '1'} {incr edges}
when {count = 16#03} {echo "count is 3 at $now"}
when -label five {count == 8'h05 or count = 00000111} {
    echo "count is [examine -decimal count] at $now"
}
when -label halt {count = 10#9} {
    echo "stopping at $now"
    stop
}
when
run 200 ns
echo "stopped at $now after $edges rising edges, count=[examine -decimal count]"
nowhen halt
nowhen edge
when {rst} {echo "rst changed to [examine rst] at $now"}
quietly force rst 1 10 ns, 0 20 ns
run 60 ns
echo "now $now, still $edges edges, count=[examine -decimal count]"
echo [catch {when {nosuch = 1} {echo no}} msg] $msg
echo [catch {when {count = 1 xor clk} {echo no}} msg] $msg
nowhen *
when
# Too late for a design that was loaded without `-debug`.
echo [catch {bp counter.vhd 24} msg] $msg
quit
