// Valid Scala constructs that the pinned grammar must keep.
// pin: class Box
// pin: class Circle
// pin: class Click
// pin: class Event
// pin: class Shout
// pin: class Util
// pin: method Box.map
// pin: method Circle.area
// pin: method Shape.area
// pin: method Shout.shout
// pin: method Util.add
// pin: trait Event
// pin: trait Shape
package pin

trait Shape {
  def area: Double
}

case class Circle(r: Double) extends Shape {
  def area: Double = math.Pi * r * r
}

sealed trait Event
object Event {
  case object Click extends Event
}

class Box[T](val value: T) {
  def map[R](f: T => R): Box[R] = new Box(f(value))
}

object Util {
  implicit class Shout(val s: String) extends AnyVal {
    def shout: String = s.toUpperCase
  }
  def add(x: Int, y: Int): Int = x + y
}

enum Color {
  case Red, Green
}
