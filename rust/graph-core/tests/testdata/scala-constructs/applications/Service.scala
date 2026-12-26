case class Box[A](value: A)
class Service {
  def save(i: Int): Int = i
  def echo[A](value: A): A = value
  def run: Int = this save(1)
  def nested: Int = echo[Service](this) save (2)
  def fresh: Box[Int] = new Box[Int](save(3))
  def pack: Box[Int] = Box[Int](echo[Int](4))
  def reference: Int => Int = echo[Int]
  def infixOnly(other: Builder) = other Box(5)
  def qualified = new external.Box[Int](6)
  def read(box: Box[Int]): Int = box match { case Box(n) => n }
}
