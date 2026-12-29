"""One isolated, synthetic source per language. Two callers and two different targets."""

C_METHODS = """static int east() { return 1; }
static int west() { return 2; }
static int pickup() { return east(); }
static int deliver() { return west(); }
"""
CLASS = "class Courier {\n" + C_METHODS + "}\n"
JS = """function east() { return 1; }
function west() { return 2; }
function pickup() { return east(); }
function deliver() { return west(); }
"""
OBJC = """__attribute__((objc_root_class))
@interface Courier
+ (int)east;
+ (int)west;
+ (int)pickup;
+ (int)deliver;
@end
@implementation Courier
+ (int)east { return 1; }
+ (int)west { return 2; }
+ (int)pickup { return [Courier east]; }
+ (int)deliver { return [Courier west]; }
@end
"""

# The compiler decides the target. The harness only requires one reference
# from each of two named callers, to distinct definitions in this file.
CASES = {
    "Go": ("Probe.go", "go/types", """package probe
func east() int { return 1 }
func west() int { return 2 }
func pickup() int { return east() }
func deliver() int { return west() }
"""),
    "Rust": ("probe.rs", "rustc MIR", """pub fn east() -> i32 { 1 }
pub fn west() -> i32 { 2 }
pub fn pickup() -> i32 { east() }
pub fn deliver() -> i32 { west() }
"""),
    "C": ("probe.c", "Clang declaration references", C_METHODS.replace("() {", "(void) {")),
    "C++": ("probe.cpp", "Clang method references", "class Courier {\npublic:\n" + C_METHODS + "};\n"),
    "Objective-C": ("probe.m", "Clang class selectors", OBJC),
    "Objective-C++": ("probe.mm", "Clang class selectors", OBJC),
    "Swift": ("probe.swift", "swiftc typed AST", """func east() -> Int { return 1 }
func west() -> Int { return 2 }
func pickup() -> Int { return east() }
func deliver() -> Int { return west() }
"""),
    "JavaScript": ("probe.js", "TypeScript resolved signatures", JS),
    "TypeScript": ("probe.ts", "TypeScript resolved signatures", JS.replace("() {", "(): number {")),
    "Java": ("Courier.java", "javac and javap", CLASS),
    "Groovy": ("Courier.groovy", "Groovy CompileStatic and javap", "@groovy.transform.CompileStatic\n" + CLASS),
    "Kotlin": ("Probe.kt", "Kotlin compiler and javap", """fun east(): Int { return 1 }
fun west(): Int { return 2 }
fun pickup(): Int { return east() }
fun deliver(): Int { return west() }
"""),
    "Python": ("probe.py", "CPython bytecode", """def east():
    return 1

def west():
    return 2

def pickup():
    return east()

def deliver():
    return west()
"""),
    "Ruby": ("probe.rb", "RubyVM send instructions", """def east
  1
end
def west
  2
end
def pickup
  east()
end
def deliver
  west()
end
"""),
    "Perl": ("probe.pl", "Perl B::Concise", """sub east { return 1; }
sub west { return 2; }
sub pickup { return east(); }
sub deliver { return west(); }
"""),
    "Lua": ("probe.lua", "LuaJIT bytecode", """function east() return 1 end
function west() return 2 end
function pickup() return east() end
function deliver() return west() end
"""),
    "Protocol Buffers": ("probe.proto", "protoc descriptor field types", """syntax = "proto3";
message East {}
message West {}
message Pickup { East item = 1; }
message Deliver { West item = 1; }
"""),
}
