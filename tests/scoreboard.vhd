-- What OSVVM's scoreboard needs. Checked against GHDL 4.1 (--std=08).
-- sg1: subprogram generics given `to_string` of a record, called on what an access
-- value points to. sg2: a procedure and a function of one profile, called as a statement.
library ieee; use ieee.std_logic_1164.all;
package tp is
  type st is record d : std_logic_vector(7 downto 0); e : std_logic_vector(2 downto 0); end record;
  function to_string(a : st) return string;
  function match(a, b : st) return boolean;
end;
package body tp is
  function to_string(a : st) return string is begin return "D=" & to_hstring(a.d) & " E=" & to_string(a.e); end;
  function match(a, b : st) return boolean is begin return a.d = b.d; end;
end;
use std.textio.all;
package gp is
  generic (type ET; type AT;
    function match(a : AT; e : ET) return boolean;
    function expected_to_string(a : ET) return string;
    function actual_to_string(a : AT) return string);
  procedure chk(a : AT; e : ET);
end;
package body gp is
  procedure chk(a : AT; e : ET) is
    variable l : line;
    type ep is access ET;
    variable p : ep;
  begin
    p := new ET'(e);
    write(l, "Received: " & actual_to_string(a));
    if not match(a, e) then write(l, "   Expected: " & expected_to_string(p.all)); end if;
    report l.all;
  end;
end;
library ieee; use ieee.std_logic_1164.all; use work.tp.all;
package ip is new work.gp generic map (ET => st, AT => st, match => match,
  expected_to_string => to_string, actual_to_string => to_string);
library ieee; use ieee.std_logic_1164.all; use work.tp.all; use work.ip.all;
entity sg1 is end;
architecture a of sg1 is begin
  process begin
    chk((x"12", "001"), (x"13", "010"));
    chk((x"12", "001"), (x"12", "010"));
    wait;
  end process;
end;
use std.textio.all;
package hp is
  subtype idt is integer;
  procedure aff(id : idt; c : boolean; m : string; en : boolean := false);
  procedure aff(c : boolean; r, e : string; en : boolean := false);
  impure function aff(id : idt; c : boolean; m : string; en : boolean := false) return boolean;
  procedure aff(n : string; c : boolean; m : string; en : boolean := false);
  type pt is protected procedure go; end protected;
end;
package body hp is
  procedure aff(id : idt; c : boolean; m : string; en : boolean := false) is begin report "id " & m; end;
  impure function aff(id : idt; c : boolean; m : string; en : boolean := false) return boolean is begin report "fn " & m; return c; end;
  procedure aff(c : boolean; r, e : string; en : boolean := false) is begin report "re " & r; end;
  procedure aff(n : string; c : boolean; m : string; en : boolean := false) is begin report "n " & m; end;
  type pt is protected body
    type rec is record id : idt; x : integer; end record;
    type arr is array (integer range <>) of rec;
    type ap is access arr;
    variable sb : ap := new arr(1 to 2);
    procedure go is
      variable w : line; variable f : boolean; variable i : integer := 1;
    begin
      write(w, string'("hello"));
      aff(sb(i).id, not f, w.all);
      deallocate(w);
    end;
  end protected body;
end;
use work.hp.all;
entity sg2 is end;
architecture a of sg2 is shared variable p : pt; begin
  process begin p.go; wait; end process;
end;
