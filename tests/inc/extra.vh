// Included from a directory given with +incdir+, inside a module.
localparam MAGIC = 8'h5a;

task check;
  input [7:0] value;
  begin
    if (value !== MAGIC) $display("no magic");
    else $display("magic at line 8 of extra.vh");
  end
endtask
