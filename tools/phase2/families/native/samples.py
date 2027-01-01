"""Only synthetic inputs. Keep equally named, incompatible candidates in the source."""
C = {
    "north.c": """static int charge(int price) { return price + 1; }
int quote(int price) { return charge(price); }
""",
    "south.c": """static int charge(int price) { return price + 2; }
int refund(int price) { return charge(price); }
""",
}
OBJC = """@interface North
- (int)charge:(int)n __attribute__((objc_direct));
@end
@implementation North
- (int)charge:(int)n { return n + 1; }
@end
@interface South
- (int)charge:(int)n __attribute__((objc_direct));
@end
@implementation South
- (int)charge:(int)n { return n + 2; }
@end
int quote(North *p) { return [p charge:3]; }
int refund(South *p) { return [p charge:5]; }
"""
FILES = {
    "C": C,
    "C++": {"ledger.cpp": """namespace ledger {
int charge(int n) { return n + 1; }
int charge(double n) { return (int)n + 2; }
}
int quote(int price) { return ledger::charge(price); }
int refund(double price) { return ledger::charge(price); }
"""},
    "Objective-C": {"ledger.m": OBJC},
    "Objective-C++": {"ledger.mm": OBJC.replace("int quote", "extern \"C\" int quote").replace("int refund", "extern \"C\" int refund")},
    "Swift": {"Ledger.swift": """func charge(_ n: Int) -> Int { n + 1 }
func charge(_ n: Double) -> Int { Int(n) + 2 }
func quote(_ price: Int) -> Int { charge(price) }
func refund(_ price: Double) -> Int { charge(price) }
"""},
    "Scala": {"Ledger.scala": """class Ledger {
  def charge(n: Int): Int = n + 1
  def charge(n: String): Int = n.length + 2
  def quote(price: Int): Int = charge(price)
  def refund(price: String): Int = charge(price)
}
"""},
    "Rattle": {"main.rt": """fn east() -> u8 { 7 }
fn west() -> u8 { east() }
fn main() -> u8 { west() }
"""},
    "Blood": {"lib.blood": """namespace ledger

pub fn fee(n: i32) -> i32 { n + 1 }

pub fn tax(n: i32) -> i32 { fee(n) + 2 }

pub fn quote(n: i32) -> i32 { tax(fee(n)) }
"""},
    "Dart": {
        "rates.dart": "int fee(int n) => n + 1;\nint tax(int n) => n * 2;\n",
        "probe.dart": """import 'rates.dart' as rates;
int quote(int price) => rates.tax(rates.fee(price));
void main() { print(quote(10)); }
""" },
    "Zig": {
        "north.zig": "pub fn charge(n: i32) i32 { return n + 1; }\n",
        "south.zig": "pub fn charge(n: i32) i32 { return n + 2; }\n",
        "probe.zig": """const north = @import("north.zig");
const south = @import("south.zig");
export fn quote(price: i32) i32 { return north.charge(price); }
export fn refund(price: i32) i32 { return south.charge(price); }
"""},
    "Solidity": {"Ledger.sol": """contract Ledger {
    function charge(uint n) internal pure returns (uint) { return n + 1; }
    function charge(bool n) internal pure returns (uint) { return n ? 2 : 3; }
    function quote(uint price) public pure returns (uint) { return charge(price); }
    function refund(bool flag) public pure returns (uint) { return charge(flag); }
}
"""},
    "Pascal": {"ledger.pas": """program Ledger;
function Fee(n: integer): integer;
begin
  Fee := n + 1;
end;
function Tax(n: integer): integer;
begin
  Tax := Fee(n) * 2;
end;
function Quote(n: integer): integer;
begin
  Quote := Tax(Fee(n));
end;
begin
  writeln(Quote(10));
end.
"""},
    "Apex": {
        "force-app/main/default/classes/Ledger.cls": """public class Ledger {
    public static Integer quote(Integer n) { return North.charge(n); }
    public static Integer refund(Integer n) { return South.charge(n); }
}
""",
        **{"force-app/main/default/classes/" + name + ".cls": f"""public class {name} {{
    public static Integer charge(Integer n) {{ return n + {i}; }}
}}
""" for i, name in enumerate(("North", "South"), 1)},
    },
    "QML": {"Ledger.qml": """import QtQml 2.12
QtObject {
    function fee(n) { console.trace(); return n + 1 }
    function tax(n) { console.trace(); return fee(n) * 2 }
    function quote(n) { return tax(fee(n)) }
    Component.onCompleted: {
        console.log("RESULT", quote(10))
        Qt.callLater(Qt.quit)
    }
}
"""},
}
