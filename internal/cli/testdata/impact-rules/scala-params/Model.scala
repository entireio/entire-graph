class Customer

class Repo

class Account

// A plain constructor parameter is no field; a val parameter and every
// case class parameter are. A path through no import is not resolved.
class Svc(repo: Repo)

class Kept(val repo: Repo)

case class Pair(repo: Repo, account: Account)

class Holder {
  val buyer: other.Customer = null
}

object Order {
  class Status
}

// A nested type through its enclosing object resolves by its name.
class Line {
  val status: Order.Status = null
}
