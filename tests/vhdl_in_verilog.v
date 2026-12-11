// A Verilog testbench around a VHDL entity: parameters to generics, wires to ports.
`timescale 1ns / 1ps

module vhdl_in_verilog_tb;
  reg clk = 0;
  reg rst = 1;
  reg [7:0] load = 8'h0d;
  wire [3:0] count;
  wire wrap;

  up_counter #(.WIDTH(4), .STEP(2)) dut (
    .clk(clk),
    .rst(rst),
    .load(load),
    .count(count),
    .wrap(wrap)
  );

  always #5 clk = ~clk;
  always @(posedge wrap) $display("%0t wrapped", $time);

  initial begin
    repeat (2) @(posedge clk);
    rst = 0;
    repeat (4) begin
      @(posedge clk);
      #1 $display("%0t count %0d wrap %b", $time, count, wrap);
    end
    $finish;
  end
endmodule
