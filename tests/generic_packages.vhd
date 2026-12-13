-- Generic packages and their instances. Checked against GHDL 4.1 (--std=08 -frelaxed).
package gp is
  generic (width : natural := 4; bias : integer := 0);
  constant top : integer := 2 ** width - 1;
  function clip(x : integer) return integer;
end;
package body gp is
  function clip(x : integer) return integer is begin
    if x + bias > top then return top; else return x + bias; end if;
  end;
end;
package gp8 is new work.gp generic map (width => 8, bias => 1);
package gp4 is new work.gp;
entity gp1 is end;
architecture a of gp1 is
  package loc is new work.gp generic map (width => 2);
begin
  process begin
    report integer'image(work.gp8.clip(300)) & " " & integer'image(work.gp8.clip(7)) & " " & integer'image(work.gp4.clip(99)) & " " & integer'image(work.gp4.top) & " " & integer'image(loc.clip(9));
    wait;
  end process;
end;

library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all;
package gq is
  generic (width : positive := 4; name : string := "q"; init : std_logic := '0');
  subtype word is unsigned(width - 1 downto 0);
  type pair is record a, b : word; end record;
  constant ones : word := (others => '1');
  shared variable calls : integer := 0;
  function wrap(x : integer) return word;
  procedure bump(signal s : inout word);
  function tag return string;
end;
package body gq is
  constant half : integer := 2 ** (width - 1);
  function helper(x : integer) return integer is begin return x mod (2 * half); end;
  function wrap(x : integer) return word is begin
    calls := calls + 1;
    return to_unsigned(helper(x), width);
  end;
  procedure bump(signal s : inout word) is begin s <= s + 1; end;
  function tag return string is begin return name & integer'image(width) & std_logic'image(init); end;
end;
package q8 is new work.gq generic map (width => 8, name => "eight");
library ieee; use ieee.std_logic_1164.all;
package q3 is new work.gq generic map (3, init => 'Z');
library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all;
use work.q8.all;
entity gq1 is end;
architecture a of gq1 is
  signal s8 : word := (others => '0');
  signal s3 : work.q3.word := work.q3.ones;
  signal p : pair;
begin
  process
    variable v : word; variable w : work.q3.word;
  begin
    v := wrap(300); w := work.q3.wrap(13); w := work.q3.wrap(14);
    report integer'image(to_integer(v)) & " " & integer'image(to_integer(w)) & " " & integer'image(v'length) & " " & integer'image(w'length);
    report tag & " " & work.q3.tag & " " & integer'image(calls) & " " & integer'image(work.q3.calls) & " " & integer'image(to_integer(ones));
    bump(s8); work.q3.bump(s3); p.a <= ones; wait for 1 ns;
    report integer'image(to_integer(s8)) & " " & integer'image(to_integer(s3)) & " " & integer'image(to_integer(p.a)) & " " & integer'image(p.b'length);
    wait;
  end process;
end;
