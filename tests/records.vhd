library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;

package records_pkg is
  type mem_t is array (0 to 3) of std_ulogic_vector(7 downto 0);
  type bus_t is record
    addr : std_ulogic_vector(7 downto 0);
    data : integer;
    we   : std_ulogic;
    mem  : mem_t;
  end record;
  constant idle_c : bus_t := (addr => x"00", data => 0, we => '0', mem => (others => (others => '0')));
  function bump (b : bus_t) return bus_t;
end package;

package body records_pkg is
  function bump (b : bus_t) return bus_t is
    variable r : bus_t;
  begin
    r := b;
    r.data := b.data + 1;
    r.addr := std_ulogic_vector(unsigned(b.addr) + 1);
    r.mem(1) := b.addr;
    return r;
  end function;
end package body;

library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;
use work.records_pkg.all;

entity records_sub is
  port (clk : in std_ulogic; i : in bus_t; o : out bus_t := idle_c);
end entity;

architecture rtl of records_sub is
begin
  process (clk)
  begin
    if rising_edge(clk) then
      o <= bump(i);
      o.we <= not i.we;
    end if;
  end process;
end architecture;

library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;
use work.records_pkg.all;

entity records is
end entity;

architecture sim of records is
  type pair_t is record
    a, b : integer;
  end record;
  type bus_arr_t is array (0 to 1) of bus_t;
  type grid_t is array (0 to 1) of mem_t;
  signal clk : std_ulogic := '0';
  signal i, o : bus_t := idle_c;
  signal arr : bus_arr_t := (others => idle_c);
  signal grid : grid_t := (others => (others => x"00"));
  signal p : pair_t := (1, 2);
  type color_t is (red, green, blue);
  type level_t is array (color_t) of integer;
  constant wide_c : boolean := true;
  signal levels : level_t := (red => 1, others => 7);
  signal word : std_ulogic_vector(31 downto 0) := x"12345678";
  signal sel : std_ulogic_vector(1 downto 0) := "00";
  signal picked : std_ulogic_vector(7 downto 0);
begin
  with sel select picked <=
    word(7 downto 0) when "00",
    word(15 downto 8) when "01" | "10",
    x"FF" when others;

  slices : process
    variable v : std_ulogic_vector(3 downto 0);
  begin
    wait for 1 ns;
    for n in 0 to 3 loop
      v := word(n*8+3 downto n*8);
      report "nibble " & integer'image(n) & " = " & to_hstring(v) & " " & to_hstring(word((n*8)+7 downto (n*8)));
    end loop;
    report "rol " & to_hstring(std_ulogic_vector(rotate_left(unsigned(word), 4)))
      & " ror " & to_hstring(std_ulogic_vector(rotate_right(unsigned(word), 8)));
    report "picked " & to_hstring(picked) & " level " & integer'image(levels(green) + levels(red));
    sel <= "10";
    wait for 1 ns;
    report "picked " & to_hstring(picked);
    sel <= "11";
    wait for 1 ns;
    report "picked " & to_hstring("0000" & sel(0) & picked(2 downto 0));
    if wide_c and (levels'length > 2) then
      report "wide";
    elsif wide_c then
      report "not reached";
    else
      report "not reached either";
    end if;
    wait;
  end process;

  clk <= not clk after 5 ns;

  u : entity work.records_sub port map (clk => clk, i => i, o => o);

  grid(1)(2) <= i.addr;
  arr(1).data <= o.data * 2;

  watch : process (o.data)
  begin
    report "o.data = " & integer'image(o.data);
  end process;

  stim : process
    variable v : bus_t := idle_c;
    variable q : pair_t;
  begin
    wait until rising_edge(clk);
    report "addr " & to_hstring(o.addr) & " data " & integer'image(o.data) & " we " & std_ulogic'image(o.we);
    v.addr := x"41";
    v.data := 7;
    v.mem := (0 => x"AA", others => x"55");
    i <= v;
    wait until rising_edge(clk);
    wait until rising_edge(clk);
    report "addr " & to_hstring(o.addr) & " data " & integer'image(o.data) & " we " & std_ulogic'image(o.we);
    report "mem " & to_hstring(o.mem(0)) & to_hstring(o.mem(1)) & to_hstring(o.mem(3));
    report "grid " & to_hstring(grid(1)(2)) & to_hstring(grid(0)(2)) & " arr " & integer'image(arr(1).data);
    assert o = bump(v) report "o is not bump(v)" severity error;
    assert o /= v report "o equals v" severity error;
    i.data <= 100;
    i.mem(3)(0) <= '1';
    wait until rising_edge(clk);
    wait until rising_edge(clk);
    report "data " & integer'image(o.data) & " mem3 " & to_hstring(o.mem(3)) & " arr " & integer'image(arr(1).data);
    q := (b => 5, a => 4);
    p <= q;
    wait for 1 ns;
    report "p " & integer'image(p.a) & " " & integer'image(p.b) & " " & integer'image(q.a + q.b);
    q := (others => 9);
    report "q " & integer'image(q.a) & " " & integer'image(q.b);
    std.env.finish;
  end process;
end architecture;
