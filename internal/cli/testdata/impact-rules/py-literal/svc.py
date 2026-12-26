from typing import Literal, Optional


class Customer:
    pass


# A Literal holds a value, not a type.
class Tagged:
    tag: Literal["Customer"]


# A string annotation is a forward reference to the type.
class Order:
    buyer: Optional["Customer"]
