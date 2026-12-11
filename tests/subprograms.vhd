-- User functions and procedures. The transcript must match GHDL's.
library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;

package util_pkg is
  function clog2(n : positive) return natural;
  function parity(v : std_logic_vector) return std_logic;
  function reverse(v : std_logic_vector) return std_logic_vector;
  function max(a, b : integer) return integer;
  function max(a, b : unsigned) return unsigned;
  function to_slv(i : natural; width : positive := 8) return std_logic_vector;
  procedure incr(variable x : inout integer; step : in integer := 1);
  procedure pulse(signal s : out std_logic; constant width : in time);
  procedure check(cond : boolean; msg : string);
  constant DEPTH  : positive := 37;
  constant ADDR_W : natural  := clog2(DEPTH);
  constant MASK   : std_logic_vector(7 downto 0) := reverse(x"1E");
end package;

package body util_pkg is
  function clog2(n : positive) return natural is
    variable r : natural := 0;
    variable p : positive := 1;
  begin
    while p < n loop
      p := p * 2;
      r := r + 1;
    end loop;
    return r;
  end function;

  function parity(v : std_logic_vector) return std_logic is
    variable p : std_logic := '0';
  begin
    for i in v'range loop
      p := p xor v(i);
    end loop;
    return p;
  end function;

  function reverse(v : std_logic_vector) return std_logic_vector is
    variable r : std_logic_vector(v'length - 1 downto 0);
  begin
    for i in 0 to v'length - 1 loop
      r(i) := v(v'high - i);
    end loop;
    return r;
  end function;

  function max(a, b : integer) return integer is
  begin
    if a > b then
      return a;
    end if;
    return b;
  end function;

  function max(a, b : unsigned) return unsigned is
  begin
    if a > b then
      return a;
    else
      return b;
    end if;
  end function;

  function to_slv(i : natural; width : positive := 8) return std_logic_vector is
  begin
    return std_logic_vector(to_unsigned(i, width));
  end function;

  procedure incr(variable x : inout integer; step : in integer := 1) is
  begin
    x := x + step;
  end procedure;

  procedure pulse(signal s : out std_logic; constant width : in time) is
  begin
    s <= '1';
    wait for width;
    s <= '0';
    wait for width;
  end procedure;

  procedure check(cond : boolean; msg : string) is
  begin
    if not cond then
      report "check failed: " & msg severity error;
      return;
    end if;
    report "ok: " & msg;
  end procedure;
end package body;

library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;
use work.util_pkg.all;

entity subprograms_tb is
  generic (N : positive := 5);
end entity;

architecture sim of subprograms_tb is
  -- A bound computed by a function call, at elaboration.
  signal addr : std_logic_vector(ADDR_W - 1 downto 0) := (others => '0');
  signal wide : std_logic_vector(clog2(N * 100) + 1 downto 0);
  signal strobe : std_logic := '0';
  signal p : std_logic;
  constant LOCAL : integer := max(clog2(N), 2) + ADDR_W;

  function double(x : integer) return integer is
  begin
    return max(x, 0) * 2;
  end function;
begin
  p <= parity(addr);

  process
    variable n : integer := 0;
    variable v : std_logic_vector(7 downto 0);
    variable arr : std_logic_vector(0 to 3) := "1000";
  begin
    report "addr_w = " & integer'image(ADDR_W) & " addr'length = " & integer'image(addr'length)
      & " wide'length = " & integer'image(wide'length) & " local = " & integer'image(LOCAL);
    report "mask = " & to_string(MASK) & " reverse = " & to_string(reverse(arr)) & " " & to_string(reverse(MASK(6 downto 2)));
    incr(n);
    incr(n, 10);
    incr(step => 100, x => n);
    report "n = " & integer'image(n) & " double = " & integer'image(double(n)) & " " & integer'image(double(-n));
    v := to_slv(165);
    report "to_slv = " & to_string(v) & " " & to_string(to_slv(5, 4)) & " max = " & integer'image(to_integer(max(unsigned(v), x"F0")));
    check(parity(v) = '0', "parity of A5");
    check(clog2(1) = 1, "this one fails on purpose");
    for i in 1 to 3 loop
      pulse(strobe, i * 1 ns);
      report "pulse " & integer'image(i) & " done at " & time'image(now);
    end loop;
    addr <= to_slv(21, ADDR_W);
    wait for 1 ns;
    report "parity signal = " & std_logic'image(p);
    wait;
  end process;

  process (strobe)
  begin
    if rising_edge(strobe) then
      report "strobe rose at " & time'image(now);
    end if;
  end process;
end architecture;
