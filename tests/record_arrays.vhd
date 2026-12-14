-- An array of records with open elements: constrained, through a port, and to overloads.
library ieee; use ieee.std_logic_1164.all;
package rr_pkg is
  type rec_t is record rdy : integer; data : std_logic_vector; id : integer; end record;
  type rec_arr is array (integer range <>) of rec_t;
  procedure get_id(signal r : inout rec_t; variable id : out integer);
  procedure get_id(signal r : inout rec_arr; constant index : in integer; variable id : out integer);
  procedure get_id(signal r : inout rec_arr; constant index : in integer; variable id : out boolean);
  procedure count(signal r : inout rec_arr; constant index : in integer; variable n : out integer);
  procedure send(signal r : inout rec_arr; constant index : in integer; d : std_logic_vector);
end;
package body rr_pkg is
  procedure get_id(signal r : inout rec_t; variable id : out integer) is begin
    id := r.id;
  end;
  procedure get_id(signal r : inout rec_arr; constant index : in integer; variable id : out integer) is begin
    id := r(index).id + r(index).data'length;
  end;
  procedure get_id(signal r : inout rec_arr; constant index : in integer; variable id : out boolean) is begin
    id := r(index).id > 0;
  end;
  procedure count(signal r : inout rec_arr; constant index : in integer; variable n : out integer) is
    variable id : integer;
  begin
    get_id(r, index, id); n := id + 100;
  end;
  procedure send(signal r : inout rec_arr; constant index : in integer; d : std_logic_vector) is begin
    r(index).data <= d; r(index).rdy <= r(index).rdy + 1; wait for 1 ns;
  end;
end;
library ieee; use ieee.std_logic_1164.all; use work.rr_pkg.all;
entity rr_ctl is port (r : inout rec_arr); end;
architecture a of rr_ctl is begin
  process variable n : integer; begin
    for i in r'range loop r(i).rdy <= 0; r(i).id <= 5 + i; r(i).data <= (r(i).data'range => '0'); end loop;
    wait for 1 ns;
    count(r, 1, n); report integer'image(n);
    send(r, 2, x"a5"); report to_hstring(r(2).data) & " " & integer'image(r(2).rdy) & " " & integer'image(r'length);
    wait;
  end process;
end;
library ieee; use ieee.std_logic_1164.all; use work.rr_pkg.all;
entity rr1 is end;
architecture a of rr1 is
  signal r : rec_arr(1 to 2)(data(7 downto 0));
begin
  u : entity work.rr_ctl port map (r => r);
  process begin wait for 3 ns; report to_hstring(r(2).data) & to_hstring(r(1).data); wait; end process;
end;
