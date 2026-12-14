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
entity dm1 is end;
architecture a of dm1 is
  type block_t is array (integer range <>) of integer_vector;
  type block_p is access block_t;
  function fresh(bw, w : integer) return block_t is
    constant base : integer_vector(w - 1 downto 0) := (others => -1);
  begin
    return block_t'(0 to 2**bw - 1 => base);
  end;
  signal bw : integer := 3;
  signal w : integer := 2;
begin
  process
    variable p : block_p;
    variable v : integer_vector(1 downto 0);
  begin
    wait for 1 ns;
    p := new block_t'(fresh(bw, w));
    p(5) := (7, 9);
    v := p(5);
    report integer'image(p'length) & " " & integer'image(p(0)'length) & " " & integer'image(v(1)) & integer'image(v(0))
      & " " & integer'image(p(4)(0)) & " " & integer'image(p(5)(0));
    wait;
  end process;
end;
entity ow1 is end;
architecture a of ow1 is
  signal clk : bit := '0';
  procedure get(signal c : in bit; v : out integer; k : in integer) is
  begin
    wait until c = '1';
    v := k * 10;
  end;
  procedure bump(signal c : in bit; v : inout integer) is
  begin
    v := v + 1; wait until c = '1'; v := v + 1;
  end;
  procedure all_of(signal c : in bit; v : out integer_vector) is
  begin
    for i in v'range loop get(c, v(i), i); end loop;
  end;
begin
  clk <= not clk after 5 ns;
  process
    variable v : integer_vector(1 to 3);
    variable n : integer := 2;
  begin
    all_of(clk, v);
    report integer'image(v(1)) & " " & integer'image(v(2)) & " " & integer'image(v(3));
    bump(clk, v(n));
    report integer'image(v(2)) & " at " & time'image(now);
    wait;
  end process;
end;
library ieee; use ieee.std_logic_1164.all;
entity ow2 is end;
architecture a of ow2 is
  signal clk : std_logic := '0';
  signal n : integer := 2;
  procedure send(signal c : in std_logic; d : in std_logic_vector) is
  begin
    wait until c = '1';
    report "sent " & to_hstring(d) & " " & integer'image(d'length);
    wait until c = '1';
    report "again " & to_hstring(d);
  end;
  procedure recv(signal c : in std_logic; d : out std_logic_vector) is
  begin
    wait until c = '1';
    d := (d'range => '1');
  end;
begin
  clk <= not clk after 5 ns;
  process
    variable v : std_logic_vector(31 downto 0) := x"12345678";
  begin
    wait for 1 ns;
    send(clk, v(n * 8 - 1 downto 0));
    n <= 3; wait for 1 ns;
    send(clk, v(n * 8 - 1 downto 0) xor x"0000FF");
    recv(clk, v(n * 8 - 1 downto 8));
    report to_hstring(v);
    wait;
  end process;
  process begin wait for 7 ns; report "other " & integer'image(n) & to_string(clk); wait for 10 ns; report "other2 " & to_string(std_logic_vector'(x"AB") & clk); wait; end process;
end;
