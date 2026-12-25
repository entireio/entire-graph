class Order:
    class Status:
        pass


# A dotted annotation through no import is not resolved: no edge.
class Line:
    status: Order.Status
