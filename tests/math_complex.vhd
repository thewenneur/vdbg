-- ieee.math_complex, compiled from the body of IEEE. Checked against GHDL 4.1.
library ieee; use ieee.math_real.all; use ieee.math_complex.all;
entity mc1 is end;
architecture a of mc1 is
  function s(x : real) return string is begin return integer'image(integer(x * 1.0e4)); end;
  function s(z : complex) return string is begin return "(" & s(z.re) & " " & s(z.im) & ")"; end;
  function s(p : complex_polar) return string is begin return "<" & s(p.mag) & " " & s(p.arg) & ">"; end;
  signal q : complex := (0.0, 0.0);
begin
  q <= q + cmplx(0.5, 1.0) after 10 ns;
  process
    variable x : complex := (3.0, 4.0); variable y : complex := cmplx(1.0, -2.0);
    variable p, r : complex_polar; variable z : complex;
  begin
    report s(abs(x)) & " " & s(arg(y)) & " " & s(get_principal_value(7.0));
    report s(x + y) & s(x - y) & s(x * y) & s(x / y) & s(-x) & s(conj(x));
    report s(x + 2.0) & s(2.0 - x) & s(x * 0.5) & s(1.0 / y) & s(y / 4.0);
    p := complex_to_polar(x); r := complex_to_polar(y);
    report s(p) & s(r) & s(polar_to_complex(p)) & s(abs(p)) & s(arg(r));
    report s(p * r) & s(p / r) & s(p + r) & s(p - r) & s(-p) & s(conj(p));
    report s(sqrt(x)) & s(exp(y)) & s(log(x)) & s(log2(x)) & s(log10(x)) & s(log(x, 3.0));
    report s(sin(y)) & s(cos(y)) & s(sinh(y)) & s(cosh(y));
    report s(sqrt(p)) & s(exp(r)) & s(log(p)) & s(sin(r)) & s(cos(r));
    report s(math_cbase_j * math_cbase_j);
    report boolean'image(x = y) & boolean'image(x /= y) & boolean'image(p = p) & boolean'image(p /= r);
    z := x; z.im := z.im + 1.0; report s(z);
    wait for 35 ns; report s(q);
    wait;
  end process;
end;
