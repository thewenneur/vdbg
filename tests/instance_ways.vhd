-- Two instances of one generic package in one design: their signals, reached through
-- aliases as port actuals, and calls that only the type of an object tells apart.
library ieee; use ieee.std_logic_1164.all;
package iw_sig is
  generic (W : integer := 8);
  type bus_t is record cyc : std_logic; adr : std_logic_vector; end record;
  signal b : bus_t(adr(W-1 downto 0));
  signal plain, other : std_logic := '0';
  alias cyc is b.cyc;
  alias adr is b.adr;
end;

library ieee; use ieee.std_logic_1164.all;
entity iw_drv is port (c : out std_logic; a : out std_logic_vector; p : out std_logic); end;
architecture a of iw_drv is begin
  c <= '1' after 1 ns; a <= (a'range => '1') after 2 ns; p <= '1' after 3 ns;
end;

library ieee; use ieee.std_logic_1164.all;
entity iw1 is end;
architecture a of iw1 is
  package m is new work.iw_sig generic map (W => 4);
  package s is new work.iw_sig generic map (W => 8);
begin
  u1 : entity work.iw_drv port map (c => m.cyc, a => m.adr, p => m.plain);
  u2 : entity work.iw_drv port map (c => open, a => s.b.adr, p => s.other);
  process begin
    wait for 5 ns;
    report std_logic'image(m.cyc) & std_logic'image(s.cyc) & " " & to_string(m.adr) & " "
      & to_string(s.adr) & " " & std_logic'image(m.plain) & std_logic'image(s.plain)
      & std_logic'image(m.other) & std_logic'image(s.other);
    wait;
  end process;
end;

package iw_box is
  generic (type item; function show(x : item) return string);
  type id_t is record n : integer; end record;
  impure function new_id(name : string) return id_t;
  procedure push(id : id_t; x : item);
  impure function count(id : id_t) return integer;
end;
package body iw_box is
  shared variable made, pushed : integer := 0;
  impure function new_id(name : string) return id_t is begin
    made := made + 1;
    report name & " is box " & integer'image(made);
    return (n => made);
  end;
  procedure push(id : id_t; x : item) is begin
    pushed := pushed + 1;
    report "box " & integer'image(id.n) & " takes " & show(x);
  end;
  impure function count(id : id_t) return integer is begin return pushed; end;
end;

package iw_ints is new work.iw_box generic map (item => integer, show => to_string);
package iw_bits is new work.iw_box generic map (item => bit_vector, show => to_string);

use work.iw_bits.all;
package iw_rec is
  type rec_t is record fifo : id_t; busy : boolean; end record;
end;

use work.iw_ints.all; use work.iw_bits.all; use work.iw_rec.all;
entity iw2 is end;
architecture a of iw2 is
  signal ints : work.iw_ints.id_t;
  signal bits : work.iw_bits.id_t;
  signal r : rec_t;
begin
  process begin
    ints <= new_id("ints");
    bits <= new_id("bits");
    wait for 1 ns;
    bits <= new_id("more bits");
    r.fifo <= new_id("in a record");
    wait for 1 ns;
    push(ints, 7);
    push(bits, "1010");
    push(r.fifo, "11");
    report integer'image(count(ints)) & " " & integer'image(count(bits)) & " " & integer'image(count(r.fifo));
    wait;
  end process;
end;
