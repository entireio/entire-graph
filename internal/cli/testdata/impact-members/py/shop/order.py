from dataclasses import dataclass

from shop.audit import audited
from shop.customer import Customer, MAX_ITEMS


@dataclass
class Order:
    buyer: Customer
    others: list[Customer]

    @audited
    def limit(self) -> int:
        return MAX_ITEMS
