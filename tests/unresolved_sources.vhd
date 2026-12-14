entity us1 is end;
architecture a of us1 is
  type ints is array (1 to 3) of integer;
  type level is (lo, mid, hi);
  type levels is array (0 to 1) of level;
  type pair is record
    n : integer;
    l : level;
  end record;
  signal s : ints := (1, 2, 3);
  signal bv : bit_vector(3 downto 0) := "1010";
  signal str : string(1 to 3) := "abc";
  signal l : levels := (mid, hi);
  signal p : pair := (7, hi);
begin
  -- One source for each element is fine.
  s(1) <= 4;
  s(2) <= 5;
  process begin s(3) <= 6; wait; end process;
end;

entity us2 is end;
architecture a of us2 is
  type ints is array (1 to 3) of integer;
  signal s : ints := (others => 0);
begin
  s(1 to 2) <= (1, 2);
  s(2) <= 5;
end;
