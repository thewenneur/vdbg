library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;

package mixed_pkg is
  type bus_t is record
    data : std_ulogic_vector(7 downto 0);
    ack  : std_ulogic_vector(1 downto 0);
    done : std_ulogic;
  end record;
  type en_list_t is array (0 to 2) of boolean;
  constant en_c : en_list_t := (true, false, true);
  function log2c (n : natural) return natural;
  function mask (size : natural) return std_ulogic_vector;
  function pick (cond : boolean; a, b : string) return string;
end package;

package body mixed_pkg is
  function log2c (n : natural) return natural is
    variable r : natural := 0;
  begin
    while 2**r < n loop
      r := r + 1;
    end loop;
    return r;
  end function;

  -- A bound that is a function of a parameter.
  function mask (size : natural) return std_ulogic_vector is
    variable r : std_ulogic_vector(7 downto 0) := (others => '1');
  begin
    if size /= 0 then
      r(log2c(size)-1 downto 0) := (others => '0');
    end if;
    return r;
  end function;

  -- Results of different lengths, chosen by a condition known at each call.
  function pick (cond : boolean; a, b : string) return string is
  begin
    if cond then
      return a;
    else
      return b;
    end if;
  end function;
end package body;

library ieee;
use ieee.std_logic_1164.all;

entity mixed_sub is
  generic (INIT : std_ulogic_vector(7 downto 0); SCALE : real);
  port (
    clk  : in  std_ulogic;
    d    : in  std_ulogic_vector(8 downto 0);
    q    : out std_ulogic_vector(7 downto 0);
    done : out std_ulogic
  );
end entity;

architecture rtl of mixed_sub is
begin
  process (clk)
  begin
    if rising_edge(clk) then
      q <= d(7 downto 0) xor INIT;
      done <= d(8);
    end if;
  end process;
  assert SCALE > 1.5 report "SCALE is too small" severity error;
end architecture;

library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;
use ieee.math_real.all;
use work.mixed_pkg.all;

entity mixed_tb is
end entity;

architecture sim of mixed_tb is
  signal clk : std_ulogic := '0';
  signal b : bus_t;
  signal lo : std_ulogic_vector(7 downto 0) := x"A5";
  signal top : std_ulogic := '1';
  signal count : integer;
  signal level : real := 0.25;
  signal flags : std_ulogic_vector(2 downto 0) := "000";
  signal as_bit : bit;
  signal rst : std_ulogic := '1';
  -- A result whose length depends on the value.
  function describe(n : integer) return string is
  begin
    if n = 0 then
      return "zero";
    end if;
    return "n=" & integer'image(n);
  end function;
  -- A message whose length is only known when the call is made.
  procedure log(prefix : string; msg : string) is
  begin
    report prefix & ": " & msg;
  end procedure;
  procedure log(msg : string) is
  begin
    log("tb", msg & "!");
  end procedure;
  signal ticks : unsigned(3 downto 0) := "1010";
begin
  clk <= not clk after 5 ns;

  -- A port given piece by piece, outputs to elements of a record, a literal for a generic.
  u : entity work.mixed_sub
    generic map (INIT => x"0F", SCALE => real(4) / 2.0)
    port map (clk => clk, d(7 downto 0) => lo, d(8) => top, q => b.data, done => b.done);

  -- Another process drives another element of the same record, through a computed index.
  acks : process (clk)
  begin
    if rising_edge(clk) then
      for i in 0 to 1 loop
        b.ack(i) <= lo(i);
      end loop;
    end if;
  end process;

  -- An asynchronous reset, released between two clock edges.
  rst <= '0' after 12 ns;
  process (clk, rst)
  begin
    if rst = '1' then
      ticks <= (others => '0');
    elsif falling_edge(clk) then
      ticks <= ticks + 1;
    end if;
  end process;

  -- A generate condition read from a constant array.
  gen : for i in 0 to 2 generate
    on_gen : if en_c(i) generate
      flags(i) <= '1';
    end generate;
  end generate;

  as_bit <= to_bit(lo(0));

  process
    variable period : time;
  begin
    report "count starts at " & integer'image(count) & ", mask " & to_hstring(mask(16)) & " " & to_hstring(mask(0));
    report describe(0) & ", " & string'(describe(count + 1)) & ".";
    log("count+2 is " & integer'image(count + 2) & " or " & describe(0));
    log("plain");
    report pick(en_c(0), "first", "second one") & " / " & pick(en_c(1), "first", "second one");
    wait until rising_edge(clk);
    wait until rising_edge(clk);
    report "data " & to_hstring(b.data) & " ack " & to_string(b.ack) & " done " & std_ulogic'image(b.done) & " flags " & to_string(flags) & " ticks " & to_string(ticks);
    report "bit " & bit'image(as_bit) & " back " & std_ulogic'image(to_stdulogic(as_bit)) & " max " & integer'image(maximum(3, 7));
    level <= round(2.5 * level * 10.0) + floor(-0.5) + sqrt(16.0);
    period := 10 ns * 1.5;
    wait for period;
    report "level*1000 = " & integer'image(integer(level * 1000.0)) & " at " & time'image(now) & " ticks " & to_string(ticks);
    if level >= 9.0 and level <= 9.25 then
      report "2**0.5*1e6 = " & integer'image(integer(2.0 ** 0.5 * 1.0e6)) & ", log2(1024) = " & integer'image(integer(log2(1024.0)));
    end if;
    std.env.finish;
  end process;
end architecture;
