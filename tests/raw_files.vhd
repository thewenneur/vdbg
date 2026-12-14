-- Files that are not text: integers, records, arrays of any length; and the characters of a
-- file of text. Reals and times read from a line.
use std.textio.all;

entity rf1 is
end entity;

architecture a of rf1 is
  type pair is record
    n : integer;
    ok : boolean;
    t : time;
  end record;
  type int_file is file of integer;
  type pair_file is file of pair;
  type bits_file is file of bit_vector;
  type chars_file is file of string;
begin
  process
    file ints : int_file;
    file pairs : pair_file;
    file bits : bits_file;
    file chars : chars_file;
    file lines : text;
    variable i, count : integer;
    variable p : pair;
    variable b : bit_vector(1 to 8);
    variable s : string(1 to 5);
    variable l : line;
    variable r : real;
    variable t : time;
  begin
    file_open(ints, "ints.bin", write_mode);
    for k in 1 to 3 loop
      write(ints, k * 1000);
    end loop;
    file_close(ints);
    file_open(ints, "ints.bin", read_mode);
    while not endfile(ints) loop
      read(ints, i);
      report "integer " & integer'image(i);
    end loop;
    file_close(ints);

    file_open(pairs, "pairs.bin", write_mode);
    write(pairs, (7, true, 3 ns));
    write(pairs, (-1, false, 2 us));
    file_close(pairs);
    file_open(pairs, "pairs.bin", read_mode);
    while not endfile(pairs) loop
      read(pairs, p);
      report "pair " & integer'image(p.n) & " " & boolean'image(p.ok) & " " & time'image(p.t);
    end loop;
    file_close(pairs);

    file_open(bits, "bits.bin", write_mode);
    write(bits, "101");
    write(bits, "11110000");
    file_close(bits);
    file_open(bits, "bits.bin", read_mode);
    while not endfile(bits) loop
      b := (others => '0');
      read(bits, b, count);
      report "bits " & integer'image(count) & " " & to_string(b);
    end loop;
    file_close(bits);

    file_open(lines, "lines.txt", write_mode);
    write(l, string'("2.5 40 ns 1.0e3 hello"));
    writeline(lines, l);
    file_close(lines);
    file_open(lines, "lines.txt", read_mode);
    readline(lines, l);
    read(l, r);
    read(l, t);
    report "real " & to_string(r, 2) & ", time " & time'image(t);
    read(l, r);
    report "real " & to_string(r, 1) & ", rest" & l.all;
    file_close(lines);

    file_open(chars, "lines.txt", read_mode);
    read(chars, s, count);
    report "characters " & integer'image(count) & " " & s;
    file_close(chars);
    wait;
  end process;
end architecture;
