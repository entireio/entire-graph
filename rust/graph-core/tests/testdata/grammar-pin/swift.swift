// Valid Swift constructs that the pinned grammar must keep.
// pin: class Bank
// pin: class Counter
// pin: enum Color
// pin: field Circle.r
// pin: field Color.green
// pin: field Color.red
// pin: field Counter.n
// pin: function fetch
// pin: method Bank.deposit
// pin: method Circle.area
// pin: method Counter.incr
// pin: method Counter.init
// pin: method Shape.area
// pin: method String.shout
// pin: protocol Shape
// pin: struct Circle
// pin: type Callback
import Foundation

protocol Shape {
    func area() -> Double
}

struct Circle: Shape {
    let r: Double
    func area() -> Double { .pi * r * r }
}

final class Counter {
    private(set) var n = 0
    init() {}
    func incr() { n += 1 }
}

enum Color: String {
    case red, green
}

extension String {
    func shout() -> String { uppercased() }
}

actor Bank {
    func deposit(_ amount: Int) async {}
}

@MainActor
func fetch<T: Decodable>(_ type: T.Type) async throws -> T? { nil }

typealias Callback = (Int) -> Void
