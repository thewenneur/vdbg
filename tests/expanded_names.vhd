-- Names expanded with the entity, the architecture, a block, a process or a subprogram,
-- and conversions on the formals of a call.
entity en1 is
  generic (width : integer := 4);
  port (p : in integer := 3);
end;
architecture a of en1 is
  signal s : integer := 10;
  function f (x : integer) return integer is
    variable v : integer := 2;
  begin
    return f.x * f.v;
  end;
  procedure get (r : out real; i : inout integer) is
  begin
    r := real(i) + 0.25;
    i := i + 1;
  end;
begin
  blk : block
    signal s : integer := 20;
  begin
    proc : process
      variable v : integer := 30;
      variable n : integer := 7;
      variable r : real := 1.0;
      variable m : real := 4.0;
    begin
      report integer'image(a.s) & integer'image(blk.s) & integer'image(proc.v) & integer'image(en1.width)
        & integer'image(en1.p) & integer'image(f(5));
      lp : for i in 1 to 2 loop
        report integer'image(lp.i + proc.v);
      end loop;
      get(integer(r) => n, real(i) => integer(m));
      report integer'image(n) & real'image(m);
      wait;
    end process;
  end block;
end;
