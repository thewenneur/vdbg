// `$write`, `$random` and indexes with unknown bits: the same lines as Icarus Verilog 12.
`timescale 1ns / 1ns

module sys_leaf (
    input  wire       clk,
    output reg  [3:0] q
);
  initial q = 0;
  always @(posedge clk) q <= q + 1;
endmodule

module sys_tb;
  reg clk = 0;
  wire [3:0] q;
  reg [7:0] mem[0:3];
  reg [1:0] index;
  reg [7:0] vector;
  integer i;

  sys_leaf leaf (
      .clk(clk),
      .q  (q)
  );

  always #5 clk = ~clk;

  initial begin
    $write("one ");
    $write("two %0d", 2);
    $write("\nthree\nfour ");
    $display("five");
    $write("open ");
    $fflush();
    for (i = 0; i < 4; i = i + 1) $display("random %0d", $random);
    $display("small %0d", $random % 10);
    for (i = 0; i < 4; i = i + 1) mem[i] = i + 8'h10;
    vector = 8'hA5;
    $display("unknown index: %h %b %b", mem[index], vector[index], vector[index+:2]);
    mem[index] = 8'hFF;
    vector[index] = 1'b0;
    index = 2;
    $display("known index: %h %b, memory %h %h %h %h, vector %h", mem[index], vector[index],
             mem[0], mem[1], mem[2], mem[3], vector);
    @(posedge clk);
    #1 $display("leaf %0d %0d", q, leaf.q);
    $write("the end");
    $finish;
  end
endmodule
