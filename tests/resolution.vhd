package bp is
  function resolved_barrier (s : integer_vector) return integer;
  subtype integer_barrier is resolved_barrier integer;
  procedure waitfor (signal sig : inout integer_barrier);
end package;
package body bp is
  function resolved_barrier (s : integer_vector) return integer is
    variable result : integer := 0;
  begin
    for i in s'range loop
      if s(i) /= 0 then
        result := result + 1;
      end if;
    end loop;
    return result;
  end function;
  procedure waitfor (signal sig : inout integer_barrier) is
  begin
    sig <= 0;
    wait until sig = 0;
    sig <= 1;
    wait for 0 ns;
  end procedure;
end package body;

use work.bp.all;
entity rs1 is end entity;
architecture a of rs1 is
  signal done : integer_barrier := 1;
begin
  p1 : process
  begin
    report "start, done=" & integer'image(done);
    wait for 5 ns;
    waitfor(done);
    report "p1 through, done=" & integer'image(done);
    wait;
  end process;
  p2 : process
  begin
    wait for 20 ns;
    report "p2 before, done=" & integer'image(done);
    waitfor(done);
    report "p2 through";
    wait;
  end process;
  p3 : process
  begin
    wait for 30 ns;
    waitfor(done);
    report "p3 through";
    wait;
  end process;
end architecture;

package tp is
  function resolved_max (s : time_vector) return time;
  subtype time_max is resolved_max time;
  function resolved_max (s : integer_vector) return integer;
  subtype integer_max is resolved_max integer;
  type rec_t is record
    rdy : integer_max;
    ack : integer_max;
    t   : time_max;
    i   : integer_max;
  end record;
end package;
package body tp is
  function resolved_max (s : time_vector) return time is
  begin
    return maximum(s);
  end function;
  function resolved_max (s : integer_vector) return integer is
  begin
    return maximum(s);
  end function;
end package body;
use work.tp.all;
entity rs2_leaf is port (r : inout rec_t); end entity;
architecture a of rs2_leaf is
begin
  process
  begin
    r.ack <= 0;
    loop
      wait until r.rdy /= r.ack;
      report "model t=" & integer'image(r.t / 1 ns) & " i=" & integer'image(r.i);
      r.ack <= r.ack + 1;
      wait for 0 ns;
    end loop;
  end process;
end architecture;
use work.tp.all;
entity rs2 is end entity;
architecture a of rs2 is
  signal r : rec_t;
  procedure send (signal r : inout rec_t; t : time; i : integer) is
  begin
    r.t <= t; r.i <= i;
    r.rdy <= r.rdy + 1;
    wait until r.rdy = r.ack;
  end procedure;
begin
  u : entity work.rs2_leaf port map (r => r);
  process
  begin
    r.rdy <= 0;
    wait for 10 ns;
    send(r, 0 ns, 5);
    wait for 10 ns;
    send(r, 12000 ns, 3);
    send(r, 7 ns, 9);
    wait;
  end process;
end architecture;

-- An aggregate as the target of a variable assignment, `to_01` of one element, functions
-- that differ by their result only, an alias with a signature beside a literal of its
-- name, a local array of records whose bounds the code computes, and the path of the
-- entity and of the architecture themselves.
library ieee; use ieee.std_logic_1164.all;
package rs3_pkg is
  type op_t is (send, get);
  type id_t is record id : integer; end record;
  type id_vec is array (integer range <>) of id_t;
  type pair_t is record data : std_logic_vector(7 downto 0); err : std_logic_vector(2 downto 0); end record;
  procedure send (x : integer; verbose : boolean := false);
  procedure send (x : string);
  alias put is send [integer, boolean];
  function find (n : string) return integer;
  function find (n : string) return boolean;
  function ids (first, last : integer) return id_vec;
end package;
package body rs3_pkg is
  procedure send (x : integer; verbose : boolean := false) is
  begin
    report "send integer " & integer'image(x);
  end procedure;
  procedure send (x : string) is
  begin
    report "send string " & x;
  end procedure;
  function find (n : string) return integer is
  begin
    return n'length;
  end function;
  function find (n : string) return boolean is
  begin
    return find(n) > 2;
  end function;
  function ids (first, last : integer) return id_vec is
    variable r : id_vec(first to last);
  begin
    for i in r'range loop
      r(i).id := r(i).id + i * 10;
    end loop;
    return r;
  end function;
end package body;

library ieee; use ieee.std_logic_1164.all;
use work.rs3_pkg.all;
entity rs3 is end entity;
architecture a of rs3 is
  signal three : id_vec(1 to 3);
begin
  process
    variable p : pair_t;
    variable v : std_logic_vector(10 downto 0) := "10100101" & "011";
    variable n : integer;
    variable b : boolean;
    variable s : std_logic;
    variable lo, hi : integer;
  begin
    (p.data, p.err) := v;
    report "data " & to_hstring(p.data) & " err " & to_string(p.err);
    s := to_01('H');
    report "to_01 " & std_logic'image(s) & std_logic'image(to_01('Z')) & std_logic'image(to_01('X', '1'));
    n := find("abcd");
    b := find("ab");
    report "find " & integer'image(n) & " " & boolean'image(b);
    put(7);
    lo := 1; hi := 3;
    three <= ids(lo, hi);
    wait for 1 ns;
    report "ids " & integer'image(three(1).id - integer'left) & " " & integer'image(three(3).id - integer'left);
    report "paths " & rs3'path_name & " " & a'path_name & " " & rs3'instance_name;
    wait;
  end process;
end architecture;

-- A resolution function with overloads: the one of the element's type is taken. A
-- negative time is printed with its sign.
package rs4_pkg is
  function biggest(s : integer_vector) return integer;
  function biggest(s : time_vector) return time;
  subtype int_big is biggest integer;
  subtype time_big is biggest time;
  type opt_t is record t : time_big; i : int_big; end record;
end;
package body rs4_pkg is
  function biggest(s : integer_vector) return integer is begin return maximum(s); end;
  function biggest(s : time_vector) return time is begin return maximum(s); end;
end;
use work.rs4_pkg.all;
entity rs4 is end;
architecture a of rs4 is
  signal r : opt_t;
begin
  r.t <= -5 us; r.i <= 2;
  process begin
    r.t <= 12 us; r.i <= 1;
    wait for 1 ns;
    report time'image(r.t) & " " & integer'image(r.i);
    r.t <= time'low;
    wait for 1 ns;
    report time'image(r.t);
    wait;
  end process;
end;

-- Inertial delay: a pending transaction that already gives the new value is kept (the
-- edge at 20 ns stays when the period changes at 17 ns), any other one is rejected.
entity rs5 is end;
architecture a of rs5 is
  signal clk : bit;
  signal baud : time := 8 ns;
begin
  process begin clk <= not clk after baud / 2; wait on clk, baud; end process;
  process begin wait for 17 ns; baud <= 12 ns; wait for 40 ns; baud <= 4 ns; wait; end process;
  process (clk) begin report "clk " & bit'image(clk) & " " & time'image(now); end process;
end;

-- The std_logic elements of a record signal are resolved between its drivers; an
-- element that is not has one driver.
library ieee; use ieee.std_logic_1164.all;
entity rs6 is end;
architecture a of rs6 is
  type r_t is record a : std_logic; n : integer; v : std_logic_vector(1 downto 0); end record;
  signal r : r_t;
begin
  r.a <= '0'; r.v <= "Z1"; r.n <= 4;
  process begin
    r.a <= '1'; r.v <= "0Z";
    wait for 1 ns;
    report std_logic'image(r.a) & to_string(r.v) & integer'image(r.n);
    r.a <= 'Z'; r.v <= "ZZ";
    wait for 1 ns;
    report std_logic'image(r.a) & to_string(r.v) & integer'image(r.n);
    wait;
  end process;
end;
