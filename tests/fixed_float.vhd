-- ieee.fixed_pkg and ieee.float_pkg, compiled from the bodies of IEEE. Checked against
-- GHDL 4.1 (--std=08).
library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all; use ieee.fixed_float_types.all; use ieee.fixed_pkg.all;
entity fx1 is end;
architecture a of fx1 is
  signal acc : sfixed(7 downto -8) := (others => '0');
  signal clk : std_logic := '0';
begin
  clk <= not clk after 5 ns;
  process (clk) begin
    if rising_edge(clk) then acc <= resize(acc + to_sfixed(-1.25, 3, -4), acc); end if;
  end process;
  process
    variable x : ufixed(3 downto -4) := to_ufixed(2.75, 3, -4);
    variable y : sfixed(3 downto -4) := to_sfixed(-1.5, 3, -4);
    variable z : sfixed(4 downto -4);
    variable m : sfixed(7 downto -8);
    variable u : ufixed(4 downto -4);
    variable q : ufixed(7 downto -8);
  begin
    report to_string(x) & " " & to_string(y);
    z := y + y; report to_string(z) & " " & integer'image(to_integer(z));
    report integer'image(integer(to_real(x) * 100.0)) & " " & integer'image(integer(to_real(y) * 100.0));
    u := x + x; report to_string(u);
    q := x * x; report to_string(q) & " " & integer'image(integer(to_real(q) * 100.0));
    m := y * y; report to_string(m);
    m := resize(y / to_sfixed(0.75, 3, -4), m); report to_string(m) & " " & integer'image(integer(to_real(m) * 1000.0));
    z := y - to_sfixed(3, 3, -4); report to_string(z);
    z := -y; report to_string(z) & " " & to_string(abs(y));
    report boolean'image(x > to_ufixed(2.5, 3, -4)) & boolean'image(y < 0) & boolean'image(y = to_sfixed(-1.5, 3, -4)) & boolean'image(x <= 2.75);
    x := resize(to_ufixed(77.3, 7, -8), x); report to_string(x);
    x := resize(to_ufixed(5.4321, 7, -8), 3, -4, fixed_wrap, fixed_truncate); report to_string(x);
    x := to_ufixed(11, x); report to_string(x) & " " & integer'image(to_integer(x));
    y := to_sfixed(std_logic_vector'(x"A8"), y); report to_string(y) & " " & to_hstring(y) & " " & to_ostring(y);
    report integer'image(to_integer(to_unsigned(x, 8))) & " " & integer'image(to_integer(to_signed(y, 8)));
    x := x sll 1; y := y sra 2; report to_string(x) & " " & to_string(y);
    y := scalb(y, 1); report to_string(y) & " " & to_string(to_slv(y));
    wait for 42 ns; report to_string(acc) & " " & integer'image(integer(to_real(acc) * 100.0));
    wait;
  end process;
end;

library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all; use ieee.fixed_float_types.all; use ieee.float_pkg.all;
entity fl1 is end;
architecture a of fl1 is
begin
  process
    variable x : float32 := to_float(2.75);
    variable y : float32 := to_float(-1.5);
    variable z : float32;
  begin
    report to_string(x) & " " & to_hstring(y);
    z := x + y; report to_string(z) & " " & integer'image(integer(to_real(z) * 100.0));
    z := x * y; report to_hstring(z) & " " & integer'image(integer(to_real(z) * 8.0));
    z := x / y; report to_hstring(z) & " " & integer'image(integer(to_real(z) * 1000.0));
    z := x - y; report to_hstring(z) & " " & integer'image(to_integer(z));
    report boolean'image(x > y) & boolean'image(y < 0.0) & boolean'image(x = to_float(2.75)) & boolean'image(isnan(z));
    z := to_float(7, z); report to_hstring(z);
    z := sqrt(to_float(2.0)); report to_hstring(z) & " " & integer'image(integer(to_real(z) * 10000.0));
    z := -abs(y); report to_hstring(z); report to_hstring(to_slv(z));
    wait;
  end process;
end;
