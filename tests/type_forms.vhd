-- An index given as a subtype indication, bounds typed by the mark, based literals with a
-- point or an exponent, an aggregate of signals as the target of an assignment.
entity tf1 is
end entity;

architecture a of tf1 is
  type word is array (0 to 3) of bit;
  type byte is array (positive range 1 to 8) of bit;
  type by_bit is array (bit range '0' to '1') of integer;
  type like_word is array (integer range word'range) of bit;
  type pair is record
    b : bit;
    n : integer;
  end record;
  signal s1 : bit;
  signal s2 : integer;
  signal hi, lo : bit_vector(3 downto 0);
begin
  (s1, s2) <= pair'('1', 7) after 1 ns;
  process
    variable k : byte;
    variable n : by_bit;
    variable w : like_word;
  begin
    k(1 to 8) := "11110000";
    n('0') := 5;
    n('1') := 6;
    report integer'image(k'length) & bit'image(k(1)) & bit'image(k(8)) & " "
      & integer'image(n('1')) & " " & integer'image(w'right);
    report integer'image(16#f#e1) & " " & integer'image(2#1_0#) & " " & integer'image(16:1f:)
      & " " & boolean'image(16#f.f#e1 = 255.0) & boolean'image(2#1.1# = 1.5)
      & boolean'image(5#1.0#e-1 = 0.2);
    (hi, lo) <= bit_vector'("10100101"), bit_vector'("00001111") after 2 ns;
    wait for 1 ns;
    report to_string(hi) & to_string(lo) & " " & bit'image(s1) & integer'image(s2);
    wait for 2 ns;
    report to_string(hi) & to_string(lo) & " " & bit'image(s1) & integer'image(s2);
    wait;
  end process;
end architecture;

-- Arrays indexed by subtypes of an enumeration and by descending subtypes.
package tf_index is
  subtype st_ind1 is integer range 1 to 4;
  subtype st_ind3 is character range 'a' to 'd';
  subtype st_ind4 is integer range 0 downto -3;
  type t_usa1_1 is array (st_ind1 range <>) of bit;
  type t_usa1_3 is array (st_ind3 range <>) of bit;
  type t_usa1_4 is array (st_ind4 range <>) of boolean;
  subtype t_csa1_1 is t_usa1_1 (st_ind1);
  subtype t_csa1_3 is t_usa1_3 (st_ind3);
  subtype t_csa1_4 is t_usa1_4 (st_ind4);
end;
use work.tf_index.all;
entity tf2 is end;
architecture a of tf2 is
  constant a1 : t_csa1_1 := ('1', '1', '0', '0');
  constant b1 : t_csa1_1 := ('1', '0', '1', '0');
  constant a3 : t_csa1_3 := ('1', '1', '0', '0');
  constant b3 : t_csa1_3 := ('1', '0', '1', '0');
  constant a4 : t_csa1_4 := (true, true, false, false);
  constant b4 : t_csa1_4 := (true, false, true, false);
  constant u1 : t_usa1_1(st_ind1) := ('1', '1', '0', '0');
  signal s1 : t_csa1_1 := ('1', '1', '0', '0');
  signal s3 : t_usa1_3(st_ind3) := ('1', '0', '1', '0');
begin
  process
    variable v4 : t_usa1_4(st_ind4) := (true, false, true, false);
  begin
    report "1";
    assert (a1 and b1) = t_csa1_1'('1', '0', '0', '0') report "c1" severity failure;
    report "2";
    assert (u1 and b1) = t_csa1_1'('1', '0', '0', '0') report "u1" severity failure;
    report "3";
    assert (a3 or b3) = t_csa1_3'('1', '1', '1', '0') report "c3" severity failure;
    report "4";
    assert (a4 xor b4) = t_csa1_4'(false, true, true, false) report "c4" severity failure;
    report "5";
    assert (s1 nand b1) = t_csa1_1'('0', '1', '1', '1') report "s1" severity failure;
    report "6";
    assert (a3 nor s3) = t_csa1_3'('0', '0', '0', '1') report "s3" severity failure;
    report "7";
    assert (a4 xnor v4) = t_csa1_4'(true, false, false, true) report "v4" severity failure;
    report "8";
    assert a4'right = -3 and v4'ascending = false report "bounds" severity failure;
    report "done";
    wait;
  end process;

  process
    subtype down is real range 20.0 downto 0.5;
    type table is array (3 to 12) of integer;
    type index is range table'range;
    subtype part is integer range table'range;
    variable p : part;
    constant old : string := %a%%b%;
    constant hex : bit_vector := x%f0%;
  begin
    report real'image(down'left) & real'image(down'high) & real'image(down'low);
    report integer'image(integer(index'left)) & integer'image(integer(index'high)) & integer'image(p);
    report old & integer'image(old'length) & integer'image(hex'length);
    assert (b"1100" and b"1010") = b"1000" report "bit strings" severity failure;
    wait;
  end process;
end;

-- Formals of a call given part by part; an index on a function called without arguments.
entity tf3 is end;
architecture a of tf3 is
  type pair is record
    a : integer;
    b : integer;
  end record;
  type row is array (1 to 2) of integer;
  type grid is array (1 to 2) of row;
  type six is array (1 to 6) of integer;
  function all_six return six is
  begin
    return (1, 2, 3, 4, 5, 6);
  end;
  function some (a, b : integer := 3) return six is
  begin
    return (a, b, 30, 40, 50, 60);
  end;
begin
  process
    procedure swap (p : inout pair; add : in integer) is
      variable t : integer;
    begin
      t := p.a;
      p.a := p.b + add;
      p.b := t + add;
    end;
    procedure fill (g : out grid; r : in row) is
    begin
      g := (r, (r(2), r(1)));
    end;
    variable v : pair := (1, 2);
    variable x, y : integer;
    variable r1, r2 : row;
  begin
    swap(p.a => v.b, p.b => v.a, add => 10);
    report integer'image(v.a) & integer'image(v.b);
    swap(p.a => x, p.b => y, add => 0);
    fill(g(2) => r1, g(1)(1) => x, g(1)(2) => y, r(1) => 7, r(2) => 8);
    report integer'image(r1(1)) & integer'image(r1(2)) & integer'image(x) & integer'image(y);
    report integer'image(all_six(4)) & integer'image(some(1, 2)(1));
    wait;
  end process;
end;
