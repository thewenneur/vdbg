-- Attributes of the design: by name, for the others of a class, through an alias, indexed.
entity ua1 is
  generic (width : integer := 8);
  port (clk : in bit := '0');
  attribute pin : integer;
  attribute pin of clk : signal is 12;
  attribute pin of width : constant is 3;
end entity;

architecture a of ua1 is
  type point is record
    x, y : integer;
  end record;
  type levels is array (positive range <>) of bit;
  attribute place : point;
  attribute note : string;
  attribute bits : levels;
  signal s1, s2, s3 : bit;
  alias first : bit is s1;
  constant k : integer := 5;
  attribute place of s1 : signal is (10, 15);
  attribute place of others : signal is (25, 77);
  attribute note of k : constant is "five";
  attribute note of a : architecture is "the body";
  attribute bits of levels : type is ('1', '0', '1');
begin
  process
  begin
    report "pins " & integer'image(clk'pin) & " " & integer'image(width'pin);
    report "places " & integer'image(s1'place.x) & " " & integer'image(first'place.y)
      & " " & integer'image(s3'place.x);
    report "notes " & k'note & ", " & a'note;
    report "bits " & bit'image(levels'bits(1)) & bit'image(levels'bits(2))
      & bit'image(levels'bits(3));
    wait;
  end process;
end architecture;

-- The bounds of a value without bounds of its own: from the index subtype.
entity ua2 is
end entity;

architecture a of ua2 is
  type mem is array (positive range <>) of bit;
  type imem is array (integer range <>) of bit;
  type lvl is (lo, mid, hi);
  type emem is array (lvl range <>) of bit;
  constant c : mem := ('1', '0', '1');
  constant s : string := "abc";
  constant i : imem := ('1', '0');
  constant e : emem := ('1', '0');
  function left_of (v : mem) return integer is
  begin
    return v'left;
  end function;
begin
  process
  begin
    report integer'image(c'left) & integer'image(c'right) & " " & integer'image(s'left)
      & " " & integer'image(left_of(('1', '1'))) & " " & integer'image(left_of("11"));
    report integer'image(i'left) & " " & lvl'image(e'left) & lvl'image(e'right);
    report bit'image(c(1)) & bit'image(c(3));
    wait;
  end process;
end architecture;
