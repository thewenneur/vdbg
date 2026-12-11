library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;
use std.textio.all;

entity textio_tb is
end entity;

architecture sim of textio_tb is
  type mem_t is array (0 to 3) of std_ulogic_vector(15 downto 0);

  -- Reads hexadecimal words at elaboration, the way memory images are loaded.
  impure function load (name : string) return mem_t is
    file f : text;
    variable l : line;
    variable c : character;
    variable m : mem_t := (others => x"0000");
    variable n : natural := 0;
    variable v : std_ulogic_vector(15 downto 0);
  begin
    file_open(f, name, read_mode);
    while not endfile(f) and n < 2 loop
      readline(f, l);
      hread(l, v);
      m(n) := v;
      n := n + 1;
    end loop;
    file_close(f);
    return m;
  end function;

  procedure make (name : string) is
    file f : text open write_mode is name;
    variable l : line;
  begin
    write(l, string'("BEEF"));
    writeline(f, l);
    write(l, string'("00ff"));
    writeline(f, l);
    write(l, string'("12 abc true 1 0101 rest"));
    writeline(f, l);
    file_close(f);
  end procedure;
begin
  process
    file f : text;
    variable l : line;
    variable i : integer;
    variable c : character;
    variable s : string(1 to 3);
    variable b : boolean;
    variable u : std_ulogic;
    variable bv : bit_vector(3 downto 0);
    variable ok : boolean;
    variable status : file_open_status;
    variable m : mem_t;
  begin
    make("textio_tmp.txt");
    m := load("textio_tmp.txt");
    report "mem " & to_hstring(m(0)) & " " & to_hstring(m(1)) & " " & to_hstring(m(3));

    file_open(f, "textio_tmp.txt", read_mode);
    readline(f, l);
    readline(f, l);
    readline(f, l);
    read(l, i);
    read(l, c);
    read(l, s);
    read(l, b);
    read(l, u);
    read(l, bv);
    report integer'image(i) & "/" & c & "/" & s & "/" & boolean'image(b) & "/" & std_ulogic'image(u) & "/" & to_string(bv);
    read(l, i, ok);
    report "number there: " & boolean'image(ok) & ", end of file: " & boolean'image(endfile(f));
    file_close(f);

    file_open(status, f, "no_such_dir/no_such_file.txt", read_mode);
    report "status " & file_open_status'image(status);

    deallocate(l);
    write(l, string'("count="));
    write(l, 42);
    write(l, ' ');
    write(l, 7, right, 4);
    write(l, string'("|"));
    write(l, string'("ab"), left, 4);
    write(l, string'("|"));
    write(l, std_ulogic'('Z'));
    write(l, true);
    write(l, 10 ns);
    hwrite(l, std_ulogic_vector'(x"C0DE"));
    file_open(f, "textio_tmp.txt", append_mode);
    writeline(f, l);
    file_close(f);
    file_open(f, "textio_tmp.txt", read_mode);
    while not endfile(f) loop
      readline(f, l);
      report "line: " & l.all;
    end loop;
    deallocate(l);
    write(l, string'("to the transcript"));
    writeline(output, l);
    wait;
  end process;
end architecture;
