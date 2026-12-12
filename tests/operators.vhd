library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;
entity ops is end entity;
architecture a of ops is
  function img (v : bit_vector) return string is
    variable r : string(1 to v'length);
    variable j : natural := 1;
  begin
    for i in v'range loop
      r(j) := character'val(48 + bit'pos(v(i)));
      j := j + 1;
    end loop;
    return r;
  end function;
  signal n : integer := 3;
begin
  process
    variable b, c : bit_vector(7 downto 0);
    variable s, t : std_logic_vector(7 downto 0);
    variable u : unsigned(7 downto 0);
    variable g : signed(7 downto 0);
    variable m : integer;
  begin
    wait for 1 ns;
    m := n;
    b := "10010110"; c := "11001010";
    report img(not b) & " " & img(b and c) & " " & img(b or c) & " " & img(b xor c) & " " & img(b nand c)
      & " " & img(b nor c) & " " & img(b xnor c);
    report img(b sll m) & " " & img(b srl m) & " " & img(b sla m) & " " & img(b sra m) & " " & img(b rol m)
      & " " & img(b ror m) & " " & img(b sll (-m)) & " " & img(b sra (-2)) & " " & img(b rol 11) & " " & img(b srl 9);
    report boolean'image(b < c) & boolean'image(b <= b) & boolean'image(b > c) & boolean'image(b = c)
      & boolean'image(bit_vector'("101") < bit_vector'("1010")) & boolean'image(string'("abc") < string'("abd"));
    s := "1001011Z"; t := "1100X010";
    report to_string(s sll m) & " " & to_string(s srl m) & " " & to_string(s rol m) & " " & to_string(s ror m)
      & " " & to_string(s sll (-1)) & " " & to_string(s and '1') & " " & to_string('0' or t) & " " & to_string(s xor '1');
    report std_logic'image(s(7) ?= t(7)) & std_logic'image(s ?= t) & std_logic'image(s ?/= t)
      & std_logic'image(std_logic_vector'("1-01") ?= std_logic_vector'("1101")) & std_logic'image(s(0) ?= '1')
      & boolean'image(s < t) & boolean'image(s >= t);
    u := "10010110"; g := "10010110";
    report to_string(u sll m) & " " & to_string(u srl m) & " " & to_string(u rol m) & " " & to_string(u ror m)
      & " " & to_string(g sll m) & " " & to_string(g srl m) & " " & to_string(g sla m) & " " & to_string(g sra m)
      & " " & to_string(u sra m) & " " & to_string(g sra (-1)) & " " & to_string(u sll (-m));
    report to_string(shift_left(u, m)) & " " & to_string(shift_right(g, m)) & " " & to_string(rotate_left(u, m))
      & " " & to_string(rotate_right(g, 10)) & " " & to_string(abs g) & " " & to_string(-g) & " " & to_string(g mod 7)
      & " " & to_string(g rem 7) & " " & to_string(g / 3) & " " & to_string(maximum(u, to_unsigned(200, 8)))
      & " " & to_string(minimum(g, to_signed(-120, 8))) & " " & integer'image(2 ** m) & " " & integer'image((-7) mod m)
      & " " & integer'image((-7) rem m);
    report std_logic'image(u ?< 200) & std_logic'image(u ?>= 200) & std_logic'image(g ?<= g)
      & " " & to_string(u and u(3)) & " " & to_string(not g) & boolean'image(u > g'length);
    wait;
  end process;
end architecture;
library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;
entity dyn is end entity;
architecture a of dyn is
  signal n : integer := 5;
  -- Every size below depends on `n`, which only the running simulation knows.
  function mix (v : std_logic_vector; k : natural) return std_logic_vector is
    variable lo : std_logic_vector(k - 1 downto 0);
    variable hi : std_logic_vector(k - 1 downto 0);
  begin
    lo := v(k - 1 downto 0);
    hi := v(2 * k - 1 downto k);
    return (lo and hi) & (lo or hi) & (lo xor hi) & (not lo) & (lo nand hi) & (hi sll 1) & (hi ror 2) & (lo and '1');
  end function;
  function sum (v : unsigned; k : natural) return unsigned is
    variable x : unsigned(k - 1 downto 0);
    variable y : unsigned(k - 1 downto 0);
    variable s : signed(k - 1 downto 0);
  begin
    x := v(k - 1 downto 0);
    y := v(2 * k - 1 downto k);
    s := signed(x);
    return (x + y) & (x - y) & (x * y) & (y / 3) & (y mod 3) & (x + 1) & unsigned(-s) & unsigned(abs s) & (x srl 2);
  end function;
  function bits (v : bit_vector; k : natural) return bit_vector is
    variable x : bit_vector(1 to k);
  begin
    x := v(v'low to v'low + k - 1);
    return (x and not x) & (x or x) & (x sla 2) & (x xor (x rol 1));
  end function;
begin
  process
    variable v : std_logic_vector(15 downto 0) := x"B3C5";
    variable b : bit_vector(0 to 9) := "1011001110";
  begin
    wait for 1 ns;
    report to_string(mix(v, n));
    report to_string(sum(unsigned(v), n));
    report to_string(mix(v, n + 2)) & " " & to_string(sum(unsigned(v), n - 2));
    report to_string(bits(b, n)) & " " & to_string(bits(b, n + 3))
      & " " & boolean'image(mix(v, n) < mix(v, n + 1)) & " " & std_logic'image(mix(v, n) ?= mix(v, n));
    wait;
  end process;
end architecture;
library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;
entity wide is end entity;
architecture a of wide is
  signal a200 : unsigned(199 downto 0) := (others => '0');
  signal b200 : unsigned(199 downto 0) := (others => '0');
begin
  process
    variable x, y : unsigned(199 downto 0);
    variable s, t : signed(139 downto 0);
    variable p : unsigned(399 downto 0);
    variable n : unsigned(127 downto 0);
  begin
    x := 200x"EF0123456789ABCDEF_FEDCBA9876543210_0F1E2D3C4B5A6978";
    y := 200x"1_0000000000000000_0000000001000001";
    a200 <= x; b200 <= y;
    wait for 1 ns;
    report to_hstring(a200 + b200) & " " & to_hstring(a200 - b200) & " " & to_hstring(x + 1) & " " & to_hstring(y - 2);
    p := x * y;
    report to_hstring(p) & " " & to_hstring(x / y) & " " & to_hstring(x mod y) & " " & to_hstring(x rem 1000);
    report boolean'image(x > y) & boolean'image(x = y) & boolean'image(x <= x) & boolean'image(y < 5)
      & " " & to_hstring(shift_left(x, 77)) & " " & to_hstring(x srl 101) & " " & to_hstring(resize(x, 130));
    s := to_signed(-5, 140); t := 140x"7FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF";
    report to_hstring(s * 3) & " " & to_hstring(s + t) & " " & to_hstring(t / s) & " " & to_hstring(t mod s)
      & " " & to_hstring(t rem s) & " " & to_hstring(-t) & " " & to_hstring(abs s) & boolean'image(s < t)
      & " " & integer'image(to_integer(s)) & " " & to_hstring(maximum(s, t));
    n := (others => '1');
    report to_hstring(n + 1) & " " & to_hstring(n * n) & " " & to_hstring(n - n) & " " & integer'image(to_integer(n(30 downto 0)))
      & " " & to_hstring(to_unsigned(77, 150)) & " " & std_logic'image(n ?> 3);
    wait;
  end process;
end architecture;
