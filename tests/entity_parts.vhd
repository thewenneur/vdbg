-- What an entity declares and states belongs to each instance; a text parameter handed on
-- to a function inside a message.
entity ep_sub is
  generic (n : integer := 3);
  constant twice : integer := 2 * n;
  constant me : string := ep_sub'path_name;
  type pair is array (0 to 1) of integer;
  function sum(p : pair) return integer is begin return p(0) + p(1); end;
begin
  assert twice < 10 report "too big: " & integer'image(twice) & " in " & me;
end;
architecture a of ep_sub is
  constant p : pair := (twice, 1);
begin
  process begin wait for 1 ns; report me & " " & integer'image(sum(p)); wait; end process;
end;

entity ep1 is end;
architecture a of ep1 is
  component ep_sub is generic (n : integer := 3); end component;
begin
  u1 : ep_sub;
  u2 : ep_sub generic map (n => 7);
end;

library ieee; use ieee.std_logic_1164.all;
entity ep2 is end;
architecture a of ep2 is
  function sq(m : string) return string is begin return "7" & m; end;
  function sr(m : string) return string is begin return m; end;
  function hx(a : std_ulogic_vector) return string is
    variable result : string(1 to 6) := "aaaaaa"; variable binary : boolean := false;
  begin
    if binary then return to_string(a); else return result; end if;
  end;
  procedure say(m : string := "") is begin
    report sr(m); report sq(m); report "<" & sq(m) & "> " & sr(m);
  end;
begin
  process variable la : std_logic_vector(23 downto 0) := x"020006";
  begin
    say(hx(la)); say("A: " & hx(la) & " D");
    wait;
  end process;
end;
