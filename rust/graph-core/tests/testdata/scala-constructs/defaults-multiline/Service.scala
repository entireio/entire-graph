class Repo { def save(i: Int): Int = i }
class Service(repo: Repo = new Repo()) {
  def save(i: Int): Int = repo.save(i)
}
case class Box(value: Int) {
  def read: Int = this match { case Box(n) => n }
  def replace: Box = this match { case Box(n) => new Box(adjust(n)) }
  def adjust(n: Int): Int = n + 1
}
object Factory {
  def fresh(): Repo = new Repo()
  def pack(n: Int): Box = Box(n)
}
