from deco import instrument as tracked
from deco import Customer as Buyer
from functools import cache
import deco


class Order:
    buyer: Buyer


@tracked
def run():
    pass


@cache
def cached():
    pass


@deco.instrument
def qualified():
    pass
