-- Forms of names and aggregates met in the VHDL-93 conformance suite.
entity nf1 is
end entity;

architecture a of nf1 is
  type ints is array (1 to 4) of integer;
  type rec is record
    a : integer;
    b : bit;
  end record;
  type grid is array (positive range 1 to 3, bit range '0' to '1') of integer;
  type by_char is array (character range <>) of boolean;
  subtype low is by_char('a' to 'e');
  type vec is array (integer range <>) of integer;
  type bv_ptr is access bit_vector;
  subtype bv4 is bv_ptr(0 to 3);
  subtype small is integer range 1 to 10;

  -- With a default, `table(2)` is a call or the second element of the result.
  function table(scale : integer := 1) return ints is
  begin
    return (scale, 2 * scale, 3 * scale, 4 * scale);
  end function;

  function pair return rec is
  begin
    return (a => 7, b => '1');
  end function;
begin
  process
    variable q : integer;
    variable g : grid;
    variable l : low;
    variable r : rec := (3, '0');
    variable x, y : bit := '1';
    variable p : bv4 := new bit_vector'("1010");
    variable n : integer;
    variable b : bit;
    constant two : vec(1 to 2) := (5, 6);
    constant four : vec(1 to 4) := 1 & 2 & two;
  begin
    q := table(2);
    report "table(2) = " & integer'image(q);
    g(3, '1') := 31;
    g(1, '0') := 10;
    report "grid = " & integer'image(g(3, '1')) & " " & integer'image(g(1, '0'));
    l := low'('a' | 'c' => true, 'd' to 'e' => false, others => true);
    report "low = " & boolean'image(l('a')) & boolean'image(l('b')) & boolean'image(l('d'));
    report "small'base'high = " & integer'image(small'base'high)
      & ", small'high = " & integer'image(small'high);
    assert (x & y) = "11" report "two bits" severity failure;
    report "four = " & integer'image(four(1)) & integer'image(four(2))
      & integer'image(four(3)) & integer'image(four(4));
    report "p = " & bit'image(p(0)) & bit'image(p(3));
    (b => b, a => n) := r;
    report "n = " & integer'image(n) & ", b = " & bit'image(b);
    n := pair.a;
    report "pair.a = " & integer'image(n);
    wait;
  end process;
end architecture;
