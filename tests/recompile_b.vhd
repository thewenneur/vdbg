-- é: a character of two bytes before the units.
package rpk is
  constant WHO : string := "second";
end;
use work.rpk.all;
architecture a of rtop is begin
  process begin report WHO; wait; end process;
end;
