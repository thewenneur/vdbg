-- A subtype range outside its type mark and a constant out of its subtype stop
-- elaboration, even when nothing uses them. A null range is fine.
entity sr1 is end entity;
architecture a of sr1 is
  type t is range 50 to 100;
  subtype null_ok is t range 1 to 0;
  subtype wrong is t range 1 to 60;
begin
end architecture;

entity sr2 is end entity;
architecture a of sr2 is
  constant c : integer range 0 to 99 := 1000;
begin
end architecture;
