library ieee;
use ieee.std_logic_1164.all;
entity txt is end entity;
architecture a of txt is
  type fmt_t is record
    s, i, f : integer;
  end record;
  function to_string (fmt : fmt_t) return string is
  begin
    return "(" & natural'image(fmt.s) & "," & integer'image(fmt.i) & "," & integer'image(fmt.f) & ")";
  end function;
  function choose (s : boolean; t, f : string) return string is
  begin
    if s then
      return t;
    else
      return f;
    end if;
  end function;
  function width (s : string) return natural is
  begin
    return s'length;
  end function;
  function pad (s : string; n : natural) return string is
    variable r : string(1 to n) := (others => '.');
  begin
    r(1 to s'length) := s;
    return r;
  end function;
  signal count : integer := 41;
begin
  process
    variable f : fmt_t := (1, -3, 12);
    variable s : string(1 to 8);
    constant img : string := integer'image(1234);
  begin
    wait for 1 ns;
    count <= count + 1;
    wait for 1 ns;
    report to_string(f) & " " & integer'image(width(to_string(f)));
    report choose(count > 40, integer'image(count), "small") & "|" & choose(count < 40, "x", time'image(now));
    report integer'image(width(integer'image(count))) & " " & integer'image(width(integer'image(count * 1000)));
    s := pad(integer'image(count), 8);
    report s & img & integer'image(img'length);
    if integer'image(count) = "42" and std_logic'image('1') = "'1'" then
      report "equal " & boolean'image(width(real'image(1.5)) > 2) & " " & to_string(count) & to_string(std_logic_vector'("1010"));
    end if;
    assert integer'image(count)(1) = '4' report "first" severity failure;
    wait;
  end process;
end architecture;
entity lo is end entity;
architecture a of lo is
  function lows (s : string) return string is
  begin
    return integer'image(s'low) & integer'image(s'high) & integer'image(s'left) & integer'image(s'length);
  end function;
  function bv (s : bit_vector) return string is
  begin
    return integer'image(s'low) & integer'image(s'high) & integer'image(s'left) & integer'image(s'length);
  end function;
  function three (n : integer) return string is
  begin
    return "(" & integer'image(n) & ")";
  end function;
  constant c : string := three(15);
  constant d : string := "ab" & "cd";
  signal n : integer := 7;
  signal b : bit_vector(7 downto 4);
begin
  process
    variable v : string(3 to 5) := "xyz";
  begin
    wait for 1 ns;
    report lows(c) & " " & lows(d) & " " & lows(three(n)) & " " & lows(integer'image(n)) & " " & lows("a" & integer'image(n));
    report lows(v) & " " & lows(v & "q") & " " & lows(v(4 to 5)) & " " & bv(b) & " " & bv(b & b) & " " & bv(b(5 downto 4) & '1');
    wait;
  end process;
end architecture;
entity leaf is
  generic (fmt : string; depth : natural := 1);
  port (p : in bit_vector(fmt'length - 1 downto 0) := (others => '0'));
end entity;
architecture a of leaf is
begin
  g : if depth > 0 generate
    i : entity work.leaf generic map (fmt => fmt & integer'image(depth), depth => depth - 1);
  end generate;
  process
  begin
    report fmt & " " & integer'image(fmt'length) & " " & integer'image(p'length);
    wait;
  end process;
end architecture;
entity fw is end entity;
architecture a of fw is
  type fmt_t is record
    s, i, f : integer;
  end record;
  function to_string (fmt : fmt_t) return string is
  begin
    return "(" & natural'image(fmt.s) & "," & integer'image(fmt.i) & "," & integer'image(fmt.f) & ")";
  end function;
  constant c : fmt_t := (1, 0, 15);
  signal s : bit_vector(7 downto 0);
begin
  i : entity work.leaf generic map (fmt => to_string(c)) port map (p => s);
end architecture;
package pk is
  function find (s : string; c : character; start : natural) return integer;
  function parse (s : string) return integer;
  function width (s : string) return natural;
end package;
package body pk is
  function find (s : string; c : character; start : natural) return integer is
    variable i : integer := start;
    variable m : integer := -1;
  begin
    while m < 0 and i <= s'high loop
      if s(i) = c then
        m := i;
      end if;
      i := i + 1;
    end loop;
    return m;
  end function;
  function parse (s : string) return integer is
    variable i : integer;
  begin
    i := s'low;
    i := find(s, '(', i);
    assert i > 0 report "missing ( in " & s severity failure;
    return i + find(s, ',', i + 1) * 10;
  end function;
  function width (s : string) return natural is
    constant f : integer := parse(s);
  begin
    return f + 1;
  end function;
end package body;
use work.pk.all;
entity leaf2 is
  generic (fmt : string);
  port (p : in bit_vector(width(fmt) - 1 downto 0) := (others => '0'));
end entity;
architecture a of leaf2 is
begin
  process
  begin
    report fmt & " " & integer'image(p'length);
    wait;
  end process;
end architecture;
use work.pk.all;
entity fv is end entity;
architecture a of fv is
  type fmt_t is record
    s, i, f : integer;
  end record;
  function to_string (fmt : fmt_t) return string is
  begin
    return "(" & natural'image(fmt.s) & "," & integer'image(fmt.i) & "," & integer'image(fmt.f) & ")";
  end function;
  constant c : fmt_t := (1, 0, 15);
  signal s : bit_vector(31 downto 0);
begin
  i : entity work.leaf2 generic map (fmt => to_string(c)) port map (p => s);
end architecture;
library ieee;
use ieee.math_real.all;
entity mr is end entity;
architecture a of mr is
  function m (x : real) return integer is
  begin
    return integer(x * 1.0e6);
  end function;
begin
  process
    variable s1 : positive := 12;
    variable s2 : positive := 3456;
    variable x : real;
    variable acc : integer := 0;
  begin
    for i in 1 to 5 loop
      uniform(s1, s2, x);
      report integer'image(s1) & " " & integer'image(s2) & " " & integer'image(m(x));
    end loop;
    report integer'image(m(sinh(0.5))) & " " & integer'image(m(cosh(0.5))) & " " & integer'image(m(tanh(0.5)))
      & " " & integer'image(m(arcsinh(0.5))) & " " & integer'image(m(arccosh(1.5))) & " " & integer'image(m(arctanh(0.5)));
    report integer'image(m(arctan(1.0, -2.0))) & " " & integer'image(m(log(8.0, 2.0))) & " " & integer'image(m(math_pi))
      & " " & integer'image(m(5.5 mod 2.0)) & " " & integer'image(m((-5.5) mod 2.0)) & " " & integer'image(m(2.0 ** 0.5))
      & " " & integer'image(m(sign(-3.0))) & " " & integer'image(m(round(2.5))) & " " & integer'image(m(log2(10.0)));
    wait;
  end process;
end architecture;
entity pcl is
  generic (n : positive := 2);
  port (d : in bit_vector(n - 1 downto 0); q : out bit_vector(n - 1 downto 0));
end entity;
architecture a of pcl is
begin
  q <= d(0) & d(1);
end architecture;
entity pc is end entity;
architecture a of pc is
  signal a0, a1, b0, b1 : bit;
begin
  i : entity work.pcl port map (d(0) => a0, d(1) => a1, q(0) => b0, q(1) => b1);
  process
  begin
    a1 <= '1';
    wait for 1 ns;
    report bit'image(b0) & bit'image(b1);
    wait;
  end process;
end architecture;
