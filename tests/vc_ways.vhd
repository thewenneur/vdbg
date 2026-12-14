library ieee; use ieee.std_logic_1164.all;
package sigpkg is
  signal flag : std_logic := '0';
  signal count : integer := 3;
  alias fl is flag;
  procedure kick(signal s : out std_logic);
end package;
package body sigpkg is
  procedure kick(signal s : out std_logic) is begin s <= '1'; end;
end package body;
library ieee; use ieee.std_logic_1164.all; use work.sigpkg.all;
entity ps1 is end;
architecture a of ps1 is
begin
  process begin
    report "start " & std_logic'image(flag) & integer'image(count);
    wait for 1 ns; kick(fl); count <= count + 1;
    wait for 1 ns; flag <= 'Z';
    wait;
  end process;
  flag <= 'H' after 3 ns;
  process (flag, count) begin
    report "flag " & std_logic'image(fl) & " count " & integer'image(count);
  end process;
end;
library ieee; use ieee.std_logic_1164.all;
entity st_in is port (d : in std_logic_vector; q : out std_logic_vector); end;
architecture a of st_in is
  signal prev : d'subtype;
begin
  process (d)
    variable v : d'subtype;
  begin
    v := d; prev <= v; q <= prev;
    report integer'image(prev'left) & " " & integer'image(prev'right) & " " & integer'image(v'length);
  end process;
end;
library ieee; use ieee.std_logic_1164.all;
entity st1 is end;
architecture a of st1 is
  signal d, q : std_logic_vector(11 downto 4) := x"00";
  signal e, r : std_logic_vector(2 to 4) := "000";
begin
  u1 : entity work.st_in port map (d, q);
  u2 : entity work.st_in port map (e, r);
  process begin
    wait for 1 ns; d <= x"a5"; e <= "101";
    wait for 1 ns; d <= x"00"; e <= "000";
    wait for 1 ns; report to_hstring(q) & " " & to_string(r);
    wait;
  end process;
end;
library ieee; use ieee.std_logic_1164.all;
entity nd1 is end;
architecture a of nd1 is
  type sp is access std_logic_vector;
  function same(x, y : std_logic_vector) return boolean is begin return x = y; end;
begin
  process
    variable p, q : sp;
    variable v : std_logic_vector(7 downto 0) := x"A5";
    variable w : std_logic_vector(7 downto 0);
  begin
    p := new std_logic_vector'(v);
    q := new std_logic_vector(3 downto 0);
    q.all := "1100";
    w := p.all;
    report to_hstring(p.all) & " " & to_hstring(w) & " " & integer'image(p.all'length)
      & " " & boolean'image(p.all = v) & boolean'image(same(p.all, x"A5")) & " " & to_string(q.all)
      & " " & integer'image(p.all'low) & integer'image(p.all'high);
    p.all := x"3C";
    report to_hstring(p.all);
    deallocate(p);
    p := new std_logic_vector'("0101");
    report to_string(p.all) & std_logic'image(p.all(1)) & integer'image(p.all'left);
    report std_logic'image(q.all(3)) & std_logic'image(q.all(q.all'left)) & std_logic'image(q.all(0))
      & integer'image(q.all'left) & integer'image(q.all'right);
    q.all(0) := '1';
    report to_string(q.all);
    wait;
  end process;
end;
entity nd2 is end;
architecture a of nd2 is
  function total(n : integer) return integer is
    variable v : integer_vector(1 to n) := (others => 3);
    variable w : integer_vector(v'range);
    variable s : integer := 0;
  begin
    w := (others => 2);
    for i in v'range loop s := s + v(i) * w(i); end loop;
    return s;
  end;
  signal k : integer := 4;
begin
  process begin wait for 1 ns; report integer'image(total(k)) & integer'image(total(k + 1)); wait; end process;
end;
package pairs is
  impure function pick(n : integer) return integer;
  impure function pick(n : integer) return integer_vector;
end package;
package body pairs is
  impure function pick(n : integer) return integer is begin return n; end;
  impure function pick(n : integer) return integer_vector is begin return (n + 1, n + 2); end;
end package body;
use work.pairs.all;
entity sp1 is end;
architecture a of sp1 is
begin
  process
    variable x, y, z : integer;
  begin
    (x, y) := pick(10);
    z := pick(10);
    report integer'image(x) & " " & integer'image(y) & " " & integer'image(z);
    wait;
  end process;
end;
library ieee; use ieee.std_logic_1164.all;
entity al1 is end;
architecture a of al1 is
  type sp is access std_logic_vector;
  function bits(l : std_logic_vector) return string is
    alias al : std_logic_vector(1 to l'length) is l;
    variable s : string(1 to l'length);
  begin
    for i in al'range loop s(i) := std_logic'image(al(i))(2); end loop;
    return s & " " & std_logic'image(al(1)) & std_logic'image(al(al'right)) & integer'image(al'left);
  end;
  signal n : integer := 6;
begin
  process
    variable p : sp;
    variable v : std_logic_vector(7 downto 0) := x"A1";
  begin
    wait for 1 ns;
    p := new std_logic_vector'(v);
    report bits(p.all);
    report bits(v(n downto 1));
    p := new std_logic_vector'("0011");
    report bits(p.all);
    wait;
  end process;
end;
library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all;
entity sv1 is end;
architecture a of sv1 is
  type slv_vector is array (integer range <>) of std_logic_vector;
  procedure show(v : slv_vector) is begin
    for i in v'range loop report integer'image(i - v'low) & " " & to_hstring(v(i)) & " " & integer'image(v(i)'length); end loop;
  end;
begin
  process begin
    show((x"A001", x"A003", x"A005"));
    show((0 => x"1", 1 => x"F"));
    wait;
  end process;
end;
library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all; use ieee.numeric_std_unsigned.all;
entity li1 is end;
architecture a of li1 is
  procedure send(v : std_logic_vector) is begin report to_hstring(v); end;
  constant W : integer := 16;
begin
  process
    variable d : std_logic_vector(W-1 downto 0);
  begin
    for i in 1 to 2 loop send(X"0000_0000" + i); end loop;
    d := (W-1 downto 8 => 'Z') & X"01";
    send(d);
    d := (W-1 downto 8 => '0') & X"01" + 5;
    send(d);
    wait;
  end process;
end;
entity sl1 is end;
architecture a of sl1 is
  function fill(size : natural) return bit_vector is
    variable v : bit_vector(1 to size);
    constant loops : integer := (size + 3) / 4;
  begin
    for i in 0 to loops - 2 loop v(1 + 4*i to 4 + 4*i) := "1010"; end loop;
    return v;
  end;
begin
  process begin report to_string(fill(3)) & " " & to_string(fill(9)); wait; end process;
end;
entity cd_in is generic (w : integer := 2; deep : boolean := false; n : integer := 1); end;
architecture a of cd_in is
begin
  process begin report integer'image(w) & " " & boolean'image(deep) & " " & integer'image(n); wait; end process;
end;
entity cd1 is end;
architecture a of cd1 is
  component cd_in is generic (w : integer := 4; deep : boolean := true; n : integer := w * 2); end component;
begin
  u1 : cd_in;
  u2 : cd_in generic map (w => 8);
  u3 : entity work.cd_in;
end;
