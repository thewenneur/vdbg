-- What the language does not allow: each is an error of vcom.
package ill_pkg is
  function missing (x : integer) return integer;
end package;

package body ill_pkg is
end package body;

entity ill1 is
end entity;

architecture a of ill1 is
  constant k : integer := 1;
  signal s : integer;
  type color is (red, green, blue);
  signal c : color;

  procedure gives is
  begin
    return 3;
  end procedure;
begin
  process
    variable v : integer;
  begin
    k := 2;
    s := 3;
    v <= 4;
    case c is
      when red => v := 1;
      when green => v := 2;
    end case;
    wait;
  end process;
end architecture;
