library ieee; use ieee.std_logic_1164.all;
entity mat2 is end;
architecture a of mat2 is
  type grid is array (natural range <>, natural range <>) of std_logic;
  type lut is array (0 to 1, 3 downto 0) of std_logic_vector(3 downto 0);
  constant L : lut := (0 => (x"1", x"2", x"3", x"4"), 1 => (others => x"f"));
  signal g : grid(0 to 2, 1 to 2) := (others => (others => '0'));
  function ones(m : grid) return natural is variable n : natural := 0; begin
    for i in m'range(1) loop for j in m'range(2) loop if m(i, j) = '1' then n := n + 1; end if; end loop; end loop;
    return n;
  end;
begin
  process begin
    g(1, 2) <= '1'; g(2, 1) <= '1';
    wait for 1 ns;
    report integer'image(ones(g)) & " " & to_string(L(0, 2)) & to_string(L(1, 0)) & integer'image(L'length(2)) & integer'image(g'high(1)) & integer'image(L'left(2)) & std_logic'image(g(1,2)) & std_logic'image(g(1,1));
    wait;
  end process;
end;
package opk is
  type vec is record x, y : integer; end record;
  function "+" (a, b : vec) return vec;
  function "-" (a : vec) return vec;
  function "*" (a : vec; k : integer) return vec;
  function "=" (a : vec; b : integer) return boolean;
  function "and" (a, b : vec) return boolean;
  function "abs" (a : vec) return integer;
end;
package body opk is
  function "+" (a, b : vec) return vec is begin return (a.x + b.x, a.y + b.y); end;
  function "-" (a : vec) return vec is begin return (-a.x, -a.y); end;
  function "*" (a : vec; k : integer) return vec is begin return (a.x * k, a.y * k); end;
  function "=" (a : vec; b : integer) return boolean is begin return a.x = b and a.y = b; end;
  function "and" (a, b : vec) return boolean is begin return a.x /= 0 and b.x /= 0; end;
  function "abs" (a : vec) return integer is begin return abs(a.x) + abs(a.y); end;
end;
library ieee; use ieee.std_logic_1164.all; use work.opk.all;
entity op1 is end;
architecture a of op1 is
begin
  process
    variable p : vec := (1, 2); variable q : vec := (3, 3); variable r : vec;
  begin
    r := -(p + q) * 2;
    report integer'image(r.x) & integer'image(r.y) & boolean'image(q = 3) & boolean'image(p = 3) & boolean'image(p and q) & integer'image(abs r) & integer'image(1 + 2 * 3) & boolean'image(p = (1, 2)) & integer'image("+"(p, q).y);
    wait;
  end process;
end;
package mk is
  type mat is array (0 to 1, 0 to 2) of integer;
  function "+" (a, b : mat) return mat;
end;
package body mk is
  function "+" (a, b : mat) return mat is
    variable r : mat;
  begin
    for i in a'range(1) loop for j in a'range(2) loop r(i, j) := a(i, j) + b(i, j); end loop; end loop;
    return r;
  end;
end;
use work.mk.all;
entity mat1 is end;
architecture a of mat1 is
signal m : mat := ((1,2,3),(4,5,6));
begin
  process
variable n : mat := (others => (others => 1)); begin wait for 1 ns; n := m + n; report integer'image(n(1,2)) & integer'image(n'length(2)) & integer'image(m(0,1)); m(1,1) <= 9; wait for 1 ns; report integer'image(m(1,1));
    wait;
  end process;
end;
