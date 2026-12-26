case class Box[A](value: A)
class Service {
  def save(i: Int): Int = i
  def echo[A](value: A): A = value
  def run: Int = this save(1)
  def selected: Int = this save(7).toInt
  def chained: Int = this save(8).toString.trim().length
  def typed: Int = this save(10).asInstanceOf[Int]
  def nested: Int = echo[Service](this) save (2)
  def fresh: Box[Int] = new Box[Int](save(3))
  def pack: Box[Int] = Box[Int](echo[Int](4))
  def reference: Int => Int = echo[Int]
  def infixOnly(other: Builder) = other Box(5)
  def selectedOnly(other: Builder) = other Box(9).toInt
  def qualified = new external.Box[Int](6)
  def read(box: Box[Int]): Int = box match { case Box(n) => n }
}
