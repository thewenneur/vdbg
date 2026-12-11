// Names across the hierarchy: down from the testbench, up from an instance, from the top.
`timescale 1ns / 1ps

module leaf (input clk);
  reg [3:0] seen = 0;
  always @(posedge clk) seen <= seen + 1;
endmodule

module mid (input clk, output tick);
  reg [2:0] cnt = 0;
  reg enable = 0;
  assign tick = cnt == 3;
  leaf inner (.clk(clk));
  always @(posedge clk) begin
    if (enable) cnt <= cnt + 1;
    // Up to the testbench, by the name of the top module.
    if (cnt == hier_tb.limit) $display("%0t limit %0d reached", $time, hier_tb.limit);
  end
endmodule

module hier_tb;
  reg clk = 0;
  reg [2:0] limit = 2;
  wire tick;

  always #5 clk = ~clk;

  initial begin
    @(negedge clk);
    dut.enable = 1;
    @(posedge dut.tick);
    $display("%0t tick, cnt %0d, leaf saw %0d", $time, dut.cnt, dut.inner.seen);
    $display("bits %b %b", hier_tb.dut.cnt[1:0], dut.inner.seen[0]);
    $finish;
  end

  // Declared after the processes that name it.
  mid dut (.clk(clk), .tick(tick));
endmodule
