// Macros, generate, tasks, functions, ports declared in the body, connections by position.
`timescale 1ns / 1ps
`define WIDTH 8
`define ADD(a, b) ((a) + (b))
`ifdef NEVER
  `define STEP 9
`else
  `define STEP 3
`endif

module stage (clk, d, q);
  parameter W = 4;
  parameter [0:0] REGISTERED = 1;
  input clk;
  input [W-1:0] d;
  output [W-1:0] q;
  reg [W-1:0] q;

  function [W-1:0] bump;
    input [W-1:0] v;
    input up;
    begin
      bump = up ? `ADD(v, `STEP) : v - `STEP;
    end
  endfunction

  generate if (REGISTERED) begin : reg_stage
    always @(posedge clk) q <= bump(d, 1'b1);
  end else begin : comb_stage
    always @* q = bump(d, 1'b0);
  end endgenerate
endmodule

module gen_tb;
  reg clk = 0;
  reg en = 0;
  reg [`WIDTH-1:0] start = 1;
  reg [`WIDTH-1:0] seen;
  reg [3:0] amount;
  reg sel;
  reg [35:0] wide;
  integer edges = 0;
  wire [`WIDTH-1:0] chain [0:3];
  wire gated = clk & en;

  assign chain[0] = start;
  genvar i;
  generate for (i = 0; i < 3; i = i + 1) begin : stages
    if (i == 1) begin
      stage #(`WIDTH, 0) s (clk, chain[i], chain[i+1]);
    end else begin
      stage #(.W(`WIDTH)) s (.clk(clk), .d(chain[i]), .q(chain[i+1]));
    end
  end endgenerate

  task show;
    input [8*5-1:0] what;
    output [`WIDTH-1:0] last;
    begin
      $display("%0t %s chain %0d %0d %0d %0d", $time, what, chain[0], chain[1], chain[2], chain[3]);
      last = chain[3];
    end
  endtask

  always #5 clk = ~clk;
  // The initial value of `clk` is an event at time 0, but not an edge to 1.
  always @(clk) edges = edges + 1;
  // A clock made from another one still reads what the registers held before the edge.
  always @(posedge gated) seen <= chain[1];

  initial begin
    #1 show("start", seen);
    en = 1;
    repeat (3) begin
      @(posedge clk);
      #1 show("clock", seen);
      start = start + 1;
    end
    $display("gated saw %0d, edges %0d", seen, edges);
    wide = 'bx;
    $display("wide %b", wide);
    // An unknown condition gives the bits both values agree on; an unknown amount gives X.
    $display("merge %b, shift %b", sel ? 4'b1100 : 4'b1010, 8'h0f << amount);
    amount = 2;
    sel = 1;
    $display("merge %b, shift %b", sel ? 4'b1100 : 4'b1010, 8'h0f << amount);
    $finish;
  end
endmodule
