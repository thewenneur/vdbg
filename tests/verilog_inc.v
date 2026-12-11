// `include, +incdir+ and +define+, $readmemh, plusargs, a function in a constant, variables
// of a block.
`timescale 1ns / 1ps
`include "verilog_inc.vh"

module inc_tb;
  `include "extra.vh"

  function integer log2;
    input integer v;
    begin
      log2 = 0;
      while (v > 1) begin
        v = v >> 1;
        log2 = log2 + 1;
      end
    end
  endfunction

  localparam DEPTH = `DEPTH;
  localparam AW = log2(DEPTH);
  reg [`WORD-1:0] mem [0:DEPTH-1];
  reg [AW-1:0] last;
  integer limit;

  initial begin : main
    integer i;
    reg [`WORD-1:0] sum;
    $readmemh("verilog_inc.hex", mem);
    if (!$value$plusargs("LIMIT=%d", limit)) limit = DEPTH;
    sum = 0;
    for (i = 0; i < limit; i = i + 1) begin
      sum = sum + mem[i];
      $display("mem[%0d] = %h", i, mem[i]);
    end
    last = DEPTH - 1;
    $display("sum %h, last address %b, at the end %h", sum, last, mem[last]);
    if ($test$plusargs("verb")) $display("verbose");
    if ($test$plusargs("quiet")) $display("quiet");
`ifdef FROM_COMMAND_LINE
    $display("defined as %0d", `FROM_COMMAND_LINE);
`else
    $display("not defined");
`endif
    $readmemb("verilog_inc.bin", mem, 1, 2);
    `SHOW(mem[1]);
    `SHOW(mem[2]);
    check(8'h5a);
    $finish;
  end
endmodule
