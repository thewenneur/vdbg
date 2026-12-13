-- A package and an entity that uses it: `stale_b.vhd` compiles the package again without
-- what this entity needs.
package stale_pk is
  constant first : integer := 1;
end;
use work.stale_pk.all;
entity stale_user is end;
architecture a of stale_user is
begin
  process begin report integer'image(first); wait; end process;
end;
