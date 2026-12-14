library ieee; use ieee.std_logic_1164.all;
package nrp is
  type wa_t is record addr : std_logic_vector; valid : std_logic; id : std_logic_vector; end record;
  type wd_t is record data : std_logic_vector; last : std_logic; end record;
  type bus_t is record wa : wa_t; wd : wd_t; end record;
end package;
library ieee; use ieee.std_logic_1164.all; use work.nrp.all;
entity nr_in is port (b : inout bus_t); end;
architecture a of nr_in is
begin
  b.wd.data <= (b.wd.data'range => 'Z');
  b.wd.last <= 'Z'; b.wa.valid <= 'Z'; b.wa.addr <= (b.wa.addr'range => 'Z'); b.wa.id <= (b.wa.id'range => 'Z');
  process (b.wa.valid) begin
    if b.wa.valid = '1' then
      report to_hstring(b.wa.addr) & " " & to_hstring(b.wa.id) & " " & integer'image(b.wd.data'length);
    end if;
  end process;
  b.wd.data <= x"5A" after 3 ns;
end;
library ieee; use ieee.std_logic_1164.all; use work.nrp.all;
entity nr1 is end;
architecture a of nr1 is
  constant W : integer := 16;
  signal bus1 : bus_t(wa(addr(W-1 downto 0), id(3 downto 0)), wd(data(7 downto 0)));
begin
  u : entity work.nr_in port map (bus1);
  bus1.wd.data <= (others => 'Z'); bus1.wd.last <= 'Z';
  process begin
    bus1.wa.addr <= x"BEEF"; bus1.wa.id <= x"3"; bus1.wa.valid <= '0';
    wait for 1 ns; bus1.wa.valid <= '1';
    wait for 4 ns; report to_hstring(bus1.wd.data) & integer'image(bus1.wa.addr'left);
    wait;
  end process;
end;
library ieee; use ieee.std_logic_1164.all;
package rap is
  type wa_t is record addr : std_logic_vector; valid : std_logic; id : std_logic_vector; end record;
  type bus_t is record wa : wa_t; last : std_logic; data : std_logic_vector; end record;
  function init(w : wa_t; v : std_logic := 'Z') return wa_t;
  function init(b : bus_t; v : std_logic := 'Z') return bus_t;
end package;
package body rap is
  function init(w : wa_t; v : std_logic := 'Z') return wa_t is
  begin
    return (addr => (w.addr'range => v), valid => v, id => (w.id'range => v));
  end;
  function init(b : bus_t; v : std_logic := 'Z') return bus_t is
  begin
    return (wa => init(b.wa, v), last => v, data => (b.data'range => v));
  end;
end package body;
library ieee; use ieee.std_logic_1164.all; use work.rap.all;
entity ra1 is end;
architecture a of ra1 is
  signal b : bus_t(wa(addr(15 downto 0), id(3 downto 0)), data(7 downto 0));
begin
  process
    variable v : b'subtype;
  begin
    b <= init(b); wait for 1 ns;
    report to_string(b.wa.addr) & " " & to_string(b.wa.id) & " " & std_logic'image(b.last) & to_string(b.data);
    v := init(b, '1');
    report to_string(v.wa.addr) & " " & to_string(v.wa.id) & " " & std_logic'image(v.wa.valid) & to_string(v.data);
    wait;
  end process;
end;
