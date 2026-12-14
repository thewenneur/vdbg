-- An array generic given element by element in a generic map.
package gp_pkg is
  type pair is record
    n : integer;
    r : real;
  end record;
  type pairs is array (1 to 2) of pair;
  type ints is array (3 downto 1) of integer;
end package;

use work.gp_pkg.all;
entity gp_sub is
  generic (first : integer; p : pairs; k : ints);
end entity;
architecture a of gp_sub is
  signal ok : boolean := false;
begin
  process
  begin
    assert first = 7 report "first";
    assert p = ((1, 1.5), (2, 2.5)) report "p";
    assert k = (30, 20, 10) report "k";
    ok <= p(1).n = 1 and p(2).r = 2.5 and k(3) = 30 and k(1) = 10;
    wait;
  end process;
end architecture;

use work.gp_pkg.all;
entity gp is
end entity;
architecture a of gp is
begin
  u : entity work.gp_sub
    generic map (7, p(2) => (2, 2.5), p(1) => (1, 1.5), k(1) => 10, k(3) => 30, k(2) => 20);
end architecture;
