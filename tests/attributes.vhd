library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all;
package pk is
  constant DEF : integer;
  constant TBL : std_logic_vector(3 downto 0);
  type color is (red, green, blue);
end;
package body pk is
  constant DEF : integer := 42;
  constant TBL : std_logic_vector(3 downto 0) := "1010";
end;
library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all; use work.pk.all;
entity alias1 is end;
architecture a of alias1 is
signal v : std_logic_vector(7 downto 0) := x"a5"; alias hi : std_logic_vector(3 downto 0) is v(7 downto 4); alias b0 is v(0);
begin
  process
variable w : std_logic_vector(0 to 7) := x"3c"; alias wl : std_logic_vector(3 downto 0) is w(0 to 3); begin wait for 1 ns; report to_hstring(hi) & std_logic'image(b0) & to_hstring(wl) & std_logic'image(wl(3)); hi <= x"f"; wait for 1 ns; report to_hstring(v);
    wait;
  end process;
end;
library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all; use work.pk.all;
entity defer is end;
architecture a of defer is

begin
  process
begin report integer'image(DEF) & to_string(TBL);
    wait;
  end process;
end;
library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all; use work.pk.all;
entity attr1 is end;
architecture a of attr1 is
signal s : std_logic := '0'; signal c : color := red;
begin
  process
variable i : integer; begin s <= '1' after 2 ns; wait for 3 ns; report boolean'image(s'stable(2 ns)) & std_logic'image(s'last_value) & time'image(s'last_event) & boolean'image(s'delayed(2 ns) = '0'); report color'image(color'succ(c)) & color'image(color'pred(blue)) & color'image(color'value("green")) & integer'image(integer'value(" 12 ")) & color'image(color'leftof(blue)) & boolean'image(color'ascending); i := color'pos(color'rightof(red)); report integer'image(i);
    wait;
  end process;
end;
library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all; use work.pk.all;
entity fn1 is end;
architecture a of fn1 is
signal v : std_logic_vector(3 downto 0) := "1X0Z"; signal u : unsigned(3 downto 0) := "10H1";
begin
  process
begin wait for 1 ns; report boolean'image(is_x(v)) & to_string(to_01(u)) & to_string(to_x01(v)) & to_string(to_x01z(v)) & to_string(to_ux01(v)) & boolean'image(std_match(v, "1--Z")) & boolean'image(std_match(u, "1-11")) & integer'image(find_leftmost(u, '1')) & integer'image(find_rightmost(u, '0')) & to_bstring(v) & to_ostring(u);
    wait;
  end process;
end;
library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all; use work.pk.all;
entity names1 is end;
architecture a of names1 is
signal s : bit;
begin
  process
begin report s'simple_name & " " & s'path_name & " " & s'instance_name; report to_string(1.5, 2) & to_string(1500 ps, ns) & to_string(3 ns);
    wait;
  end process;
end;
library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all; use work.pk.all;
entity sigattr is end;
architecture a of sigattr is
signal clk : std_logic := '0'; signal q : integer := 0;
begin
  process
begin clk <= '1' after 1 ns, '0' after 2 ns; wait until clk'event and clk = '1'; report boolean'image(clk'active) & boolean'image(q'quiet(1 ns)) & time'image(now); q <= 1; wait on q'transaction; report integer'image(q) & boolean'image(q'event) & integer'image(q'driving_value);
    wait;
  end process;
end;
library ieee; use ieee.std_logic_1164.all;
entity sig2 is end;
architecture a of sig2 is
  signal clk : std_logic := '0';
  signal d, q : std_logic_vector(3 downto 0) := "0000";
  signal n : integer := 0;
  alias dl : std_logic_vector(3 downto 0) is d;
begin
  clk <= not clk after 5 ns;
  d <= "0001" after 3 ns, "0011" after 12 ns, "0011" after 14 ns, "0111" after 23 ns;
  q <= d'delayed(2 ns);
  process (clk) begin
    if clk'event and clk = '1' and clk'last_value = '0' then
      report "rise " & to_string(d) & " " & to_string(d'last_value) & " " & time'image(d'last_event)
        & " " & boolean'image(d'stable(4 ns)) & " " & boolean'image(dl'quiet(2 ns)) & " " & to_string(q)
        & " " & time'image(d'last_active) & " " & boolean'image(clk'stable) & boolean'image(d'stable);
    end if;
  end process;
  process begin
    wait on d'transaction; n <= n + 1;
    report "tx " & integer'image(n) & " " & time'image(now) & boolean'image(d'active) & boolean'image(d'event);
  end process;
  process (q) begin report "q " & to_string(q) & " " & time'image(now); end process;
  process (d'delayed) begin report "dd " & to_string(d'delayed) & to_string(d); end process;
end;
