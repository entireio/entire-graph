Verilog and SystemVerilog now list ports with their declared directions and
named instances under the enclosing module or interface. Named non-ANSI
ports keep their external names for bit and range selections. Instances
resolve to the nearest visible module. Full analysis links SystemVerilog
interface ports to their interface and respects visible data types with
the same name. Both language revisions advance so existing indexes pick up
the corrected port names and bindings.
