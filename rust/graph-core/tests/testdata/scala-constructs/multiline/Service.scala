trait Repo { def save(i: Int): Int }
class Service(repo: Repo) {
  def save(i: Int): Int = repo.save(i)
}
object Factory { def make(r: Repo): Service = new Service(r) }
