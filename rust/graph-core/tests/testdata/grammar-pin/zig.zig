// Valid Zig constructs that the pinned grammar must keep.
// pin: enum Color
// pin: function helper
// pin: method Ledger.add
// pin: struct Ledger
const std = @import("std");

pub const Ledger = struct {
    total: i64 = 0,

    pub fn add(self: *Ledger, amount: i64) void {
        self.total += amount;
    }
};

const Color = enum { red, green };

pub fn helper(comptime T: type, x: T) T {
    return x;
}

test "add" {
    var l = Ledger{};
    l.add(1);
}
