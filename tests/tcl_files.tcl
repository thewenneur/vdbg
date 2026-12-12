set f [open tcl_files.tmp w]
puts $f "one"
puts -nonewline $f "two"
puts $f " three"
close $f
set f [open tcl_files.tmp a]
puts $f last
close $f
set f [open tcl_files.tmp]
puts [gets $f]
while {[gets $f line] >= 0} { puts "$line [string length $line] [eof $f]" }
puts [eof $f]
close $f
set f [open tcl_files.tmp r]
puts [read -nonewline $f]
close $f
puts [catch {gets $f} m]
puts $m
puts [catch {open /nonexistent/x} m]

file delete tcl_files.tmp
puts [file exists tcl_files.tmp]
# Dictionaries.
set d [dict create a 1 b 2 a 3]
puts "$d [dict size $d] [dict get $d a] [dict exists $d c] [dict keys $d] [dict values $d]"
dict set d c x 5
dict set d c y {6 7}
dict lappend d l p q
dict append d b 0
dict incr d n
dict incr d n 4
puts $d
puts "[dict get $d c y] [dict exists $d c z] [dict exists $d c x]"
dict unset d c x
puts [dict remove $d a l]
puts [dict merge {a 1 b 2} {b 3 c 4}]
puts [dict replace {a 1} a 2 z 9]
dict for {k v} $d { puts "$k=$v" }
puts [catch {dict get $d nope} m]
puts $m
puts [dict keys {ab 1 ac 2 b 3} a*]
# scan
puts [scan "12 abc 0x1f 3.5" "%d %s 0x%x %f" a b c e]
puts "$a $b $c $e"
puts [scan "ff:10" "%x:%d"]
puts [scan "x7" "x%d%d" p q]
puts [scan "A" %c]
puts [scan "  42abc" "%2d%s"]
puts [scan "1,2" "%d,%*d"]
