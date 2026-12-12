// SystemVerilog as RTL uses it: a package, typedef, enum, packed struct, always_ff and
// always_comb, '0 and '1, ++ and +=, inside, unique case, casts.
`timescale 1ns / 1ps

package fsm_pkg;
  localparam int WIDTH = 8;
  typedef logic [WIDTH-1:0] word_t;
  typedef enum logic [1:0] {IDLE, LOAD, RUN, DONE} state_t;
  typedef struct packed {
    logic       valid;
    logic [2:0] tag;
    word_t      data;
  } item_t;

  function automatic word_t twice(input word_t v);
    return v << 1;
  endfunction
endpackage

module machine
  import fsm_pkg::*;
(
  input  logic  clk,
  input  logic  rst_n,
  input  logic  start,
  input  word_t din,
  output item_t item,
  output logic  busy
);
  state_t state, next;
  word_t  acc;
  logic [2:0] steps;

  always_comb begin
    next = state;
    unique case (state)
      IDLE: if (start) next = LOAD;
      LOAD: next = RUN;
      RUN:  if (steps == 3'd2) next = DONE;
      DONE: next = IDLE;
    endcase
  end

  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin
      state <= IDLE;
      acc   <= '0;
      steps <= '0;
      item  <= '0;
    end else begin
      state <= next;
      case (state)
        LOAD: begin
          acc   <= din;
          steps <= '0;
        end
        RUN: begin
          acc   <= twice(acc) + word_t'(steps);
          steps <= steps + 1'b1;
        end
        DONE: begin
          item.valid <= 1'b1;
          item.tag   <= steps;
          item.data  <= acc;
        end
        default: item.valid <= 1'b0;
      endcase
    end
  end

  assign busy = state inside {LOAD, RUN};
endmodule

package util_pkg;
  typedef enum {RED, GREEN = 5, BLUE} color_t;
  typedef struct packed {
    logic [3:0] hi;
    logic [3:0] lo;
  } pair_t;
  typedef struct packed {
    pair_t pair;
    bit    flag;
  } outer_t;

  // Used in a constant and at run time.
  function automatic int ones_in(input int value);
    int n = 0;
    for (int i = 0; i < 32; i++) begin
      if (i >= 16) break;
      if (((value >> i) & 1) == 0) continue;
      n++;
    end
    return n;
  endfunction
endpackage

module sv_more (
  input  logic              clk,
  input  logic        [3:0] ones,
  output util_pkg::outer_t  out
);
  import util_pkg::ones_in;
  localparam int COUNT = ones_in(16'hF0F1);
  util_pkg::color_t color = util_pkg::GREEN;
  byte total = 0;
  shortint unset;

  always_ff @(posedge clk) begin
    out.pair.hi <= ones;
    out.pair.lo <= 4'(COUNT);
    out.flag <= total inside {[3 : 5], 9};
    total <= total + 8'(ones_in(int'(total)) + 1);
    if (color == util_pkg::GREEN) color <= util_pkg::BLUE;
    else color <= util_pkg::RED;
  end

  always @(posedge clk)
    #1 $display("more: total %0d out %b color %0d unset %0d", total, out, color, unset);
endmodule

module sv_basic_tb;
  import fsm_pkg::*;

  logic clk = 0;
  logic rst_n = 0;
  logic start = 0;
  word_t din = 8'h05;
  item_t item;
  logic busy;
  int cycles = 0;
  bit [3:0] ones = '1;

  machine dut (.*);

  util_pkg::outer_t out;
  sv_more more (.clk, .ones, .out(out));

  always #5 clk = ~clk;
  always @(posedge clk) cycles++;

  initial begin
    repeat (2) @(negedge clk);
    rst_n = 1;
    start = 1;
    @(negedge clk);
    start = 0;
    for (int i = 0; i < 8; i++) begin
      @(negedge clk);
      $display("%0t state %0d busy %b acc %h item %b.%0d.%h", $time, dut.state, busy, dut.acc,
               item.valid, item.tag, item.data);
      if (item.valid) break;
    end
    cycles += 100;
    $display("cycles %0d ones %b whole item %h size %0d", cycles, ones, item, $bits(item_t));
    $finish;
  end
endmodule
