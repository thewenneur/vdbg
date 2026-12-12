# The language.
set a 5; set b "x y"
puts "a=$a b=$b ${a}th [expr {$a * 2}] \$a \[x\] \x41é\t|"
puts {braces $a [not run] \n}
set l [list a {b c} "" {d{e}} \{ {$x}]
puts "$l / [llength $l] / [lindex $l 1] / [lindex $l end] / [lrange $l 1 end-1]"
puts [list "a b" c\\d {} "#x" "un\{bal" "q\"uote"]
proc add {x {y 10} args} { return [expr {$x + $y + [llength $args]}] }
puts "[add 1] [add 1 2] [add 1 2 3 4]"
proc fact {n} { if {$n <= 1} { return 1 } else { return [expr {$n * [fact [expr {$n - 1}]]}] } }
puts [fact 10]
foreach {k v} {a 1 b 2 c} { puts "$k=$v" }
foreach x {1 2} y {a b c} { puts "$x$y" }
for {set i 0} {$i < 10} {incr i} { if {$i == 2} continue; if {$i > 4} break; puts -nonewline "i$i " }
puts ""
set i 0; while {$i < 3} { incr i 2 }; puts $i
# expr
puts [expr {1 + 2 * 3 ** 2}],[expr {7 / 2}],[expr {-7 / 2}],[expr {-7 % 3}],[expr {7.0 / 2}],[expr {1e3}],[expr {0x1f + 0b101}]
puts [expr {1 < 2 && 2 < 1 || !0}],[expr {"abc" eq "abc"}],[expr {"abc" < "abd"}],[expr {5 in {1 5 9}}],[expr {2 > 1 ? "yes" : "no"}]
puts [expr {abs(-3)}],[expr {int(3.7)}],[expr {round(2.5)}],[expr {double(2)}],[expr {max(1, 5, 3)}],[expr {min(2.5, 1)}],[expr {sqrt(16)}],[expr {pow(2, 10)}]
puts [expr {1 << 4}],[expr {0xff & 0x0f | 0x100 ^ 1}],[expr {~5}],[expr {10 % 3}],[expr {2 ** 10}],[expr {1.5 + 1}],[expr {3 * 1.0}],[expr {10 / 4.0}]
puts [expr {[info exists nothere] && $nothere > 1}],[expr {1 || [error boom]}],[expr {0 ? [error a] : 7}]
puts [expr 1+1],[expr {"1" == 1}],[expr {1 == 1.0}],[expr {"a" == "b"}],[expr {true && yes}],[expr {1e-5}],[expr {1.0e20}],[expr {100000.0 * 100000.0}]
puts [catch {expr {1 / 0}} msg]:$msg
puts [catch {expr {"a" + 1}} msg]:$msg
puts [catch {nosuchcmd 1} msg]:$msg
puts [catch {set nosuchvar} msg]:$msg
puts [catch {error "my error"} msg]:$msg
puts [catch {return 5} msg]:$msg
puts [catch {add} msg]:$msg
# strings
puts [string length "hello"],[string toupper abc],[string tolower ABC],[string trim "  x  "],[string trimleft xxabc x],[string trimright abc.. .]
puts [string index hello 1],[string index hello end],[string range hello 1 3],[string range hello 2 end],[string range hello 3 1]|
puts [string first lo hello],[string first z hello],[string last l hello],[string first l hello 3]
puts [string match a*c abc],[string match {a?[b-d]} axc],[string match -nocase A* abc],[string match a abc]
puts [string equal a a],[string equal -nocase A a],[string compare a b],[string compare b a],[string compare a a]
puts [string map {a 1 b 2} abcab],[string repeat ab 3],[string replace hello 1 3 XY],[string reverse abc],[string cat a b c]
puts [string is integer 12],[string is integer 1x],[string is double 1.5],[string is alpha abc],[string is digit 12a],[string is integer ""],[string is integer -strict ""]
puts [format "%d|%5d|%-5d|%05d|%x|%X|%o|%c|%s|%10s|%-10s|%.2f|%8.3f|%e|%g|%g|%%" 42 42 42 42 255 255 8 65 str right left 3.14159 2.71828 12345.678 0.0001 1234567.0]
puts [format "%+d % d %#x %5.1f%%" 5 5 255 99.55]
# lists
set l {3 1 2}
puts [lsort $l]/[lsort -integer -decreasing {10 9 100}]/[lsort -unique {b a b}]/[lreverse $l]/[lsearch $l 1]/[lsearch $l 9]/[lsearch -exact {a* ab} a*]
puts [join {a b c} ,]/[split a,b,,c ,]/[split "a b"]/[split abc {}]/[concat {a b} c { d }]/[linsert {a b} 1 x y]/[lreplace {a b c d} 1 2 X]/[lrepeat 2 a b]
lappend m a "b c"; lappend m d
puts $m/[lassign {1 2 3} p q]/$p$q
puts [lindex {{a b} {c d}} 1 0]/[llength {}]/[lindex {a b} 5]|
# arrays, scopes
set arr(x) 1; set arr(y) 2; set key y
puts $arr(x)$arr($key)/[array size arr]/[lsort [array names arr]]/[array exists arr]/[array exists nope]/[info exists arr(x)]/[info exists arr(z)]
array set colors {red 1 green 2}
puts [array get colors red]/$colors(green)
set g 1
proc bump {} { global g; incr g }
proc setit {name v} { upvar $name var; set var $v }
proc outer {} { set loc 1; inner; return $loc }
proc inner {} { uplevel { set loc 99 }; upvar 1 loc l2; incr l2 }
bump; bump; setit z 7
puts $g/$z/[outer]
puts [info exists g]/[info exists nope]/[info procs bu*]/[info args add]
# switch, eval, subst, misc
foreach v {a b zz 12} {
  switch -glob -- $v {
    a { puts "is a" }
    b -
    z* { puts "b or z: $v" }
    default { puts "other: $v" }
  }
}
puts [switch x {x {expr 1} y {expr 2}}]
set cmd {puts}; eval $cmd "evaluated"
eval [list puts "listed arg"]
puts [subst {a=$a [expr 1+1] \x41}]
set s "multi
line"; puts $s
puts [string length $s]
if {$a == 5} then { puts then } elseif {$a == 6} { puts elseif } else { puts else }
if {$a == 6} { puts then } elseif {$a == 5} { puts elseif }
if 0 { puts no } else { puts else2 }
set args2 {1 2}; puts [add {*}$args2]
puts [file tail /a/b/c.txt]/[file dirname /a/b/c.txt]/[file extension c.tar.gz]/[file rootname /a/c.txt]/[file join a b c]/[file exists /nonexistent]/[file dirname x]
puts "[incr newvar] [incr newvar 5] [append s2 a b c]"
rename add plus; puts [plus 1 1]
puts [catch {break} m]/[catch {continue} m]/[catch {unset nonexist}]
unset a; puts [info exists a]
puts done ;# trailing comment
