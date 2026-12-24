Valid PHP 8.1 enum `enum Status: string { case ...; const ...; public function
nameFor() }` is reported as E_PARSE_ERROR. As a result nameFor is emitted as a
top-level function (not a method of enum Status) and LABELS as a top-level
variable. Correct output would parse cleanly with Status.nameFor as a method
contained in the enum.

check: shows failure E_PARSE_ERROR "Status.php"
check: lacks symbol PHP:Status.php:method:Status.nameFor 
