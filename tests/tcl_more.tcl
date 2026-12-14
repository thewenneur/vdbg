# The Tcl language: what tclsh 8.6 prints for this script is in the .out file.
puts [regexp {(\d+) ns} "time 120 ns" all n]/$all/$n
puts [regexp -nocase {^ERR} "error: x"]/[regexp {z} abc]/[regexp -all {a} banana]/[regexp -inline {(a)(n)} banana]/[regexp -all -inline {an} banana]
puts [regsub {a} banana X]/[regsub -all {a} banana X]/[regsub -all {(a)(n)} banana {<\2\1&>}]/[regsub -all {x} banana Y out]/$out
puts [regsub -all {[aeiou]} "hello world" {\\&}]/[regexp -- {-x} "a-xb"]
# more language corners
set x 3
puts "nested [string repeat "[expr {$x + 1}]-" 2] end"
puts {a\
   b}
puts "a\
   b"
set long [list a \
    b c]
puts $long
proc p {a args} { return "$a|$args|[llength $args]" }
puts [p 1]/[p 1 2 {3 4}]
puts [expr {$x > 2 ? [string toupper yes] : "no"}][expr { 1 +
  2 }]
puts [string range "abcdef" end-2 end]/[lindex {a b c} end-1]/[lrange {a b c d} 0 1]
set d "a.b.c"; puts [join [lreverse [split $d .]] /]
puts [catch {error "inner"} e]$e/[catch {expr {1 +}} e]/[catch {foreach} e]
proc r {} { foreach i {1 2 3} { if {$i == 2} { return "early $i" } }; return late }
puts [r]
proc lv {} { return [info level] }; puts [lv]/[info level]
puts [expr {int(7.9)}]/[expr {7 / 2 * 2}]/[expr {7 % -3}]/[expr {-7 / -2}]/[expr {2 ** 3 ** 2}]/[expr {(1 + 2) * 3}]/[expr {- 3 + 5}]/[expr {!1}]/[expr {5 > 3 > 1}]
puts [expr {1.0 / 3}]/[expr {0.1 + 0.2}]/[expr {3.0}]/[expr {1e10}]/[expr {123456789.0 * 1000}]/[expr {1.5e300 * 1e10}]
puts [expr {"10" + 5}]/[expr {" 7 " * 2}]/[expr {0x10}]/[expr {010 + 1}]/[expr {1 ? "a b" : 2}]
puts [format %s|%5s|%-5s|%.1s| a b c def][format %3d|%-3d|%03d 7 7 7][format "%5.2f|%-8.3e|%G" 3.14159 31415.9 0.00001234]
puts [string map {abc X b Y} abcbb][string first "" abc][string trim "xxhixx" x][string totitle hello]
variable v1 6 v2 seven v3
proc vars {} { variable v1; variable v4 8; return $v1/[info exists v3] }
puts $v1/$v2/[info exists v3]/[vars]/$v4
