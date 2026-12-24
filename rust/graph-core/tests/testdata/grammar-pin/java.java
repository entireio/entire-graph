// Valid Java constructs that the pinned grammar must keep.
// pin: class Circle
// pin: class Square
// pin: class Util
// pin: enum Color
// pin: field Square.side
// pin: interface Shape
// pin: method Circle.area
// pin: method Color.next
// pin: method Shape.area
// pin: method Square.Square
// pin: method Square.area
// pin: method Util.describe
// pin: method Util.first
// pin: method Util.text
package pin;

import java.util.List;

public sealed interface Shape permits Circle, Square {
    double area();
}

record Circle(double r) implements Shape {
    public double area() { return Math.PI * r * r; }
}

final class Square implements Shape {
    private final double side;
    Square(double side) { this.side = side; }
    @Override
    public double area() { return side * side; }
}

enum Color {
    RED, GREEN;
    Color next() { return this == RED ? GREEN : RED; }
}

@interface Marker {}

class Util {
    static <T> T first(List<T> xs) { return xs.get(0); }
    static String describe(Object o) {
        return switch (o) {
            case Circle c -> "circle";
            default -> "other";
        };
    }
    String text() {
        return """
            hello
            """;
    }
}
