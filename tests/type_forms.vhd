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
