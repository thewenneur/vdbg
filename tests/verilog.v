`timescale 1ns/1ns
module alu #(parameter W = 8) (
  input  [W-1:0] a, b,
  input  [2:0] op,
  output reg [W-1:0] y,
  output zero, parity
);
  localparam HALF = W / 2;
  assign zero = ~|y;
  assign parity = ^y;
  always @* begin
    case (op)
      3'd0: y = a + b;
      3'd1: y = a - b;
      3'd2: y = a & b;
      3'd3, 3'd4: y = a ^ b;
      3'd5: y = {a[HALF-1:0], b[W-1:HALF]};
      3'd6: y = a << b[1:0];
      default: y = (a > b) ? a : b;
    endcase
  end
endmodule

module ops_tb;
  reg [7:0] a = 8'h3c, b = 8'd5;
  reg [2:0] op = 0;
  wire [7:0] y;
  wire zero, parity;
  reg [7:0] mem [0:3];
  reg signed [7:0] s = -8'sd4;
  reg [3:0] hi, lo;
  reg [15:0] wide;
  reg clk = 0;
  integer i, n;
  alu #(.W(8)) dut (.a(a), .b(b), .op(op), .y(y), .zero(zero), .parity(parity));
  always #5 clk = ~clk;
  always @(posedge clk) mem[op[1:0]] <= y;
  initial begin
    for (i = 0; i < 8; i = i + 1) begin
      op = i;
      #10 $display("op=%0d y=%h zero=%b parity=%b", op, y, zero, parity);
    end
    $display("mem %h %h %h %h", mem[0], mem[1], mem[2], mem[3]);
    $display("signed %d %0d %d", s, s >>> 1, s + 8'sd10);
    $display("unsigned shift %b, mixed %0d", s >> 1, s + 8'd10);
    {hi, lo} = 8'ha5;
    wide = {2{a}};
    $display("hi=%b lo=%h wide=%h bits=%b", hi, lo, wide, wide[11 -: 4]);
    $display("x: %b %h %d eq=%b ceq=%b", 4'b1x0z, 8'bxxxx1010, hi + 4'bx, 4'b1x == 4'b1x, 4'b1x === 4'b1x);
    n = 0;
    while (n < 3) n = n + 1;
    repeat (2) @(negedge clk);
    $display("n=%0d at %0t %s%%", n, $time, "ok");
    a = 0; b = 0; op = 2;
    wait (zero) $display("zero at %0t, a&&b=%b !a=%b", $time, a && b, !a);
    if (wide[3:0] == 4'hc && (a | b) == 0) $display("logic ok %d", $signed(lo));
    $finish;
  end
endmodule
module vcounter #(parameter WIDTH = 4) (
  input  wire clk,
  input  wire rst,
  output reg  [WIDTH-1:0] count,
  output wire wrap
);
  assign wrap = (count == {WIDTH{1'b1}});
  always @(posedge clk or posedge rst) begin
    if (rst)
      count <= 0;
    else
      count <= count + 1'b1;
  end
endmodule

module vcounter_tb;
  reg clk = 0;
  reg rst = 1;
  wire [3:0] count;
  wire wrap;
  integer i;
  vcounter #(.WIDTH(4)) dut (.clk(clk), .rst(rst), .count(count), .wrap(wrap));
  always #5 clk = ~clk;
  initial begin
    #12 rst = 0;
    for (i = 0; i < 20; i = i + 1) begin
      @(posedge clk);
      if (wrap) $display("wrap at %0t, count=%d", $time, count);
    end
    #1 $display("done: count=%h %b", count, count);
    $finish;
  end
endmodule
