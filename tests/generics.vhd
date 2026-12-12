-- gen
library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;
entity gen is
  generic (
    width : positive := 8;
    name  : string := "none";
    ratio : real := 1.0;
    delay : time := 1 ns;
    mask  : std_logic_vector(7 downto 0) := x"00";
    poly  : std_logic_vector := "1";
    level : std_logic := '0';
    flag  : boolean := false;
    mode  : severity_level := note;
    code  : unsigned(3 downto 0) := "0000";
    letter : character := 'a');
end entity;
architecture a of gen is
begin
  process
  begin
    wait for delay;
    report "width=" & integer'image(width) & " name=" & name & " (" & integer'image(name'length) & ")";
    report "ratio*4=" & integer'image(integer(ratio * 4.0)) & " mask=" & integer'image(to_integer(unsigned(mask)))
      & " poly'length=" & integer'image(poly'length) & " poly(left)=" & std_logic'image(poly(poly'left))
      & " level=" & std_logic'image(level) & " flag=" & boolean'image(flag)
      & " mode=" & severity_level'image(mode) & " code=" & integer'image(to_integer(code)) & " letter=" & letter;
    wait;
  end process;
end architecture;
-- red
library ieee;
use ieee.std_logic_1164.all;
use ieee.std_logic_misc.all;
entity red is end entity;
architecture a of red is
  signal v : std_logic_vector(3 downto 0) := "0110";
begin
  process
    variable e : std_logic_vector(-1 downto 0);
  begin
    for i in 1 to 3 loop
      wait for 1 ns;
      report std_logic'image(and_reduce(v)) & std_logic'image(or_reduce(v)) & std_logic'image(xor_reduce(v))
        & std_logic'image(nand_reduce(v)) & std_logic'image(nor_reduce(v)) & std_logic'image(xnor_reduce(v))
        & std_logic'image(and_reduce(e)) & std_logic'image(or_reduce(e))
        & std_logic'image(or v) & std_logic'image(and v) & std_logic'image(xor v(2 downto 0));
      if i = 1 then v <= "1111"; else v <= "0X00"; end if;
    end loop;
    wait;
  end process;
end architecture;
-- rng
library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;
entity rng is end entity;
architecture a of rng is
  subtype addr_r is integer range 5 downto 0;
  subtype small is natural range 2 to 9;
  subtype same is small;
  type level is range -3 to 3;
  signal a : unsigned(addr_r) := "101101";
  signal v : std_logic_vector(small);
begin
  process
    variable n : natural := 0;
  begin
    report integer'image(integer'high) & " " & integer'image(integer'low) & " " & integer'image(natural'low)
      & " " & integer'image(positive'left) & " " & integer'image(natural'high);
    report integer'image(addr_r'high) & integer'image(addr_r'low) & integer'image(addr_r'left) & integer'image(addr_r'right)
      & " " & integer'image(same'high) & integer'image(small'left) & " " & integer'image(a'length) & integer'image(v'left);
    for i in addr_r loop
      n := n + i;
    end loop;
    for i in same loop
      n := n + 10;
    end loop;
    report integer'image(n) & " " & integer'image(to_integer(a)) & " " & integer'image(integer(level'high) - integer(level'low));
    wait;
  end process;
end architecture;
-- el
library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;
entity el is end entity;
architecture a of el is
  type slv_array is array (natural range <>) of std_logic_vector;
  signal s : slv_array(0 to 2)(3 downto 0) := (others => x"5");
begin
  process
    variable v : slv_array(1 downto 0)(7 downto 0);
  begin
    v(0) := x"A5"; v(1) := x"0F";
    s(1) <= v(0)(3 downto 0);
    wait for 1 ns;
    report integer'image(to_integer(unsigned(s(1)))) & " " & integer'image(to_integer(unsigned(s(2))))
      & " " & integer'image(to_integer(unsigned(v(1)))) & " " & integer'image(v'length) & integer'image(v(0)'length) & integer'image(s(0)'left);
    wait;
  end process;
end architecture;
-- blk
library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;
entity blk is end entity;
architecture a of blk is
  subtype low_r is integer range 3 downto 0;
  signal word : std_logic_vector(7 downto 0) := x"00";
  signal src  : unsigned(7 downto 0) := x"A7";
  signal clk  : std_logic := '0';
begin
  word(low_r) <= std_logic_vector(src(low_r));
  b_pl : block is
    signal stage : std_logic_vector(3 downto 0) := "0000";
    constant inc : natural := 2;
  begin
    stage <= word(low_r) when rising_edge(clk);
    word(7 downto 4) <= std_logic_vector(unsigned(stage) + inc);
  end block;
  process
  begin
    wait for 1 ns;
    clk <= '1';
    wait for 1 ns;
    report integer'image(to_integer(unsigned(word)));
    wait;
  end process;
end architecture;
-- fold
library ieee;
use ieee.std_logic_1164.all;
entity fold is
  generic (mode : string := "wide");
end entity;
architecture a of fold is
  function same (x, y : string) return boolean is
  begin
    if x'length /= y'length then
      return false;
    end if;
    for i in 0 to x'length - 1 loop
      if x(x'left + i) /= y(y'left + i) then
        return false;
      end if;
    end loop;
    return true;
  end function;
  function pick (c : boolean; x, y : natural) return natural is
  begin
    if c then return x; else return y; end if;
  end function;
  constant w : natural := pick(same(mode, "wide"), 8, 4);
  signal src : std_logic_vector(7 downto 0) := x"5A";
  signal dst : std_logic_vector(w - 1 downto 0);
begin
  -- The branch that the generic rules out does not fit `dst`.
  process (all)
  begin
    if same(mode, "wide") then
      dst <= src;
    else
      dst <= src(3 downto 0);
    end if;
  end process;
  process
  begin
    wait for 1 ns;
    report "dst'length=" & integer'image(dst'length) & " dst(1)=" & std_logic'image(dst(1));
    wait;
  end process;
end architecture;
