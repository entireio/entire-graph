import models


class Customer:
    pass


class Order:
    buyer: models.Customer


class Local:
    customer: Customer
