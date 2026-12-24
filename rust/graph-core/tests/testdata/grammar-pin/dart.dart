// Valid Dart constructs that the pinned grammar must keep.
// pin: class Circle
// pin: class Event
// pin: class Shape
// pin: enum Color
// pin: function fetch
// pin: function pair
// pin: method Circle.Circle
// pin: method Circle.area
// pin: method Logger.log
// pin: method Shape.area
// pin: method Shout.shout
// pin: trait Logger
// pin: type Callback
// pin: type Shout
import 'dart:async';

abstract interface class Shape {
  double area();
}

final class Circle implements Shape {
  final double r;
  const Circle(this.r);
  @override
  double area() => 3.14 * r * r;
}

sealed class Event {}

mixin Logger {
  void log(String m) => print(m);
}

enum Color { red, green }

extension Shout on String {
  String shout() => toUpperCase();
}

Future<int> fetch() async => 1;

(int, String) pair() => (1, 'a');

typedef Callback = void Function(int);
