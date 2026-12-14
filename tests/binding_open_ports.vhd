-- A component instance without a port map, bound by a configuration specification
-- whose port map names the ports of the component.
entity bop_leaf is
  generic (width : integer := 1);
  port (a : in integer := 0; q : out integer);
end entity;

architecture a of bop_leaf is
begin
  q <= a + width;
end architecture;

entity bop1 is
end entity;

architecture a of bop1 is
  component cell
    generic (w : integer := 5);
    port (din : in integer := 37; dout : out integer);
  end component;
  for u1 : cell use entity work.bop_leaf(a)
    generic map (width => w)
    port map (a => din, q => dout);
begin
  u1 : cell;

  process
  begin
    wait for 1 ns;
    report "done";
    wait;
  end process;
end architecture;
