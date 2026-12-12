-- The IEEE and Synopsys packages that read vectors as numbers. Each top was checked
-- against GHDL 4.1 (--std=08 -fsynopsys).
library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std_unsigned.all;
entity nu1 is end;
architecture a of nu1 is
  signal a, b : std_logic_vector(7 downto 0) := x"00";
begin
  process
    variable v : std_logic_vector(7 downto 0) := x"F0"; variable w : std_logic_vector(3 downto 0) := "0011";
    variable i : integer;
  begin
    v := v + 1; report to_hstring(v);
    v := v + w; report to_hstring(v);
    v := v - x"05"; report to_hstring(v);
    v := 3 + v; report to_hstring(v);
    i := to_integer(v); report integer'image(i);
    v := to_slv(200, 8); report to_hstring(v) & " " & to_hstring(to_stdlogicvector(5, 4)) & to_hstring(to_std_logic_vector(9, 8));
    report boolean'image(v > w) & boolean'image(v = 200) & boolean'image(w < 4) & boolean'image(v >= x"C8") & boolean'image(v /= 200) & boolean'image(3 <= w);
    report to_hstring(w * w) & " " & to_hstring(v / w) & " " & to_hstring(v mod w) & " " & to_hstring(v rem 7) & " " & to_hstring(resize(w, 8)) & to_hstring(resize(v, 4));
    report to_hstring(shift_left(v, 2)) & to_hstring(shift_right(v, 3)) & to_hstring(rotate_left(v, 1)) & to_hstring(rotate_right(v, 1)) & to_hstring(v sll 1) & to_hstring(v srl 1);
    report to_hstring(maximum(v, x"0F")) & to_hstring(minimum(v, x"0F")) & " " & integer'image(find_leftmost(v, '1')) & integer'image(find_rightmost(v, '1'));
    report std_logic'image(v ?= x"C8") & std_logic'image(v ?> w) & std_logic'image(w ?<= 3);
    a <= a + 1; wait for 1 ns; b <= a + b + 2; wait for 1 ns; report to_hstring(a) & to_hstring(b);
    wait;
  end process;
end;

library ieee; use ieee.std_logic_1164.all; use ieee.std_logic_arith.all; use ieee.std_logic_unsigned.all;
entity sa1 is end;
architecture a of sa1 is
  signal cnt : std_logic_vector(7 downto 0) := (others => '0');
  signal clk : std_logic := '0';
begin
  clk <= not clk after 5 ns;
  process (clk) begin
    if clk'event and clk = '1' then cnt <= cnt + 1; if cnt = 3 then cnt <= "11111110"; end if; end if;
  end process;
  process
    variable v : std_logic_vector(7 downto 0) := x"F0"; variable w : std_logic_vector(3 downto 0) := "0011";
    variable u : unsigned(7 downto 0) := "10000001"; variable s : signed(7 downto 0) := "10000001";
    variable i : integer;
  begin
    v := v + w; report integer'image(conv_integer(v)) & " " & integer'image(conv_integer(u)) & " " & integer'image(conv_integer(s));
    v := v - 1; v := v + '1'; report integer'image(conv_integer(v));
    v := conv_std_logic_vector(300, 8); report integer'image(conv_integer(v)) & " " & integer'image(conv_integer(conv_unsigned(9, 4))) & " " & integer'image(conv_integer(conv_signed(-3, 4)));
    report boolean'image(v > w) & boolean'image(v = 44) & boolean'image(w < 4) & boolean'image(u > 100) & boolean'image(s < 0) & boolean'image(s < u);
    u := u + 1; s := s - 1; u := unsigned(v) + u; report integer'image(conv_integer(u)) & " " & integer'image(conv_integer(s));
    report integer'image(conv_integer(ext(w, 8))) & " " & integer'image(conv_integer(signed(sxt("1010", 8)))) & " " & integer'image(conv_integer(shl(u, "10"))) & " " & integer'image(conv_integer(shr(s, "1")));
    v := w * w; report integer'image(conv_integer(v)) & " " & integer'image(conv_integer(unsigned'(u * u))) & " " & integer'image(conv_integer(signed'(abs(s)))) & " " & integer'image(conv_integer(signed'(-s)));
    report integer'image(conv_integer('1')) & integer'image(conv_integer(conv_std_logic_vector(-1, 4)));
    wait for 62 ns; report integer'image(conv_integer(cnt));
    wait;
  end process;
end;

library ieee; use ieee.std_logic_1164.all; use ieee.std_logic_arith.all; use ieee.std_logic_signed.all;
entity ss1 is end;
architecture a of ss1 is
begin
  process
    variable v : std_logic_vector(7 downto 0) := x"F0"; variable w : std_logic_vector(3 downto 0) := "1011";
  begin
    report integer'image(conv_integer(v)) & " " & integer'image(conv_integer(w));
    v := v + w; report integer'image(conv_integer(v));
    v := v - 1; report integer'image(conv_integer(v));
    report boolean'image(v < w) & boolean'image(v < 0) & boolean'image(w = -5) & boolean'image(v >= w);
    v := abs(v); report integer'image(conv_integer(v));
    v := -v; report integer'image(conv_integer(v));
    v := w * w; report integer'image(conv_integer(v));
    v := shr(v, "10"); report integer'image(conv_integer(v));
    wait;
  end process;
end;

library ieee; use ieee.numeric_bit.all;
entity nb1 is end;
architecture a of nb1 is
  signal cnt : unsigned(3 downto 0) := "0000";
  signal clk : bit := '0';
begin
  clk <= not clk after 5 ns;
  process (clk) begin
    if rising_edge(clk) then cnt <= cnt + 1; end if;
  end process;
  process
    variable u : unsigned(7 downto 0) := "10000001"; variable s : signed(7 downto 0) := "10000001";
    variable b : bit_vector(7 downto 0);
  begin
    report integer'image(to_integer(u)) & " " & integer'image(to_integer(s));
    u := u + 200; s := s - 1; report integer'image(to_integer(u)) & " " & integer'image(to_integer(s));
    u := to_unsigned(77, 8); s := to_signed(-77, 8); report integer'image(to_integer(u * 2 / 3)) & " " & integer'image(to_integer(s / 3)) & " " & integer'image(to_integer(s rem 5)) & " " & integer'image(to_integer(s mod 5));
    report boolean'image(u > 76) & boolean'image(s < u'length) & boolean'image(u = "01001101") & boolean'image(s /= -77);
    u := shift_left(u, 2); s := shift_right(s, 2); report integer'image(to_integer(u)) & " " & integer'image(to_integer(s));
    u := rotate_left(u, 3); s := resize(s, 8); report integer'image(to_integer(u)) & " " & integer'image(to_integer(resize(s, 4))) & " " & integer'image(to_integer(resize(u, 12)));
    b := bit_vector(u); u := unsigned(b) xor "11110000"; u := not u; report integer'image(to_integer(u)) & " " & integer'image(to_integer(-s)) & " " & integer'image(to_integer(abs(s)));
    u := u sll 1; u := u srl 2; report integer'image(to_integer(u));
    wait for 42 ns; report integer'image(to_integer(cnt));
    wait;
  end process;
end;

library ieee; use ieee.numeric_bit_unsigned.all;
entity nbu1 is end;
architecture a of nbu1 is
begin
  process
    variable v : bit_vector(7 downto 0) := x"F0"; variable w : bit_vector(3 downto 0) := "0011";
  begin
    v := v + w; report integer'image(to_integer(v));
    v := v - 1; v := v + 5; report integer'image(to_integer(v));
    v := to_bitvector(300, 8); report integer'image(to_integer(v)) & boolean'image(v > w) & boolean'image(v = 44);
    v := w * w; v := resize(w, 8) + v; report integer'image(to_integer(v));
    v := shift_left(v, 3); v := v / 5; report integer'image(to_integer(v)) & " " & integer'image(to_integer(v mod 7));
    wait;
  end process;
end;

library ieee; use ieee.numeric_bit.all;
entity nb2 is end;
architecture a of nb2 is
  signal cnt, c2 : unsigned(3 downto 0) := "0000";
  signal clk : bit := '0';
  signal n : integer := 0;
begin
  clk <= not clk after 5 ns;
  process (clk) begin
    if rising_edge(clk) then cnt <= cnt + 1; n <= n + 1; end if;
    if clk'event and clk = '1' then c2 <= c2 + 1; end if;
  end process;
  process begin
    wait for 42 ns; report integer'image(to_integer(cnt)) & " " & integer'image(n)& " " & integer'image(to_integer(c2));
    wait;
  end process;
end;

