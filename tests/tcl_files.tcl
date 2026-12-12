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
