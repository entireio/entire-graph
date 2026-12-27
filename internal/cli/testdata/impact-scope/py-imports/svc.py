def tracked(fn):
    return fn


class Imported:
    from functools import lru_cache as tracked

    @tracked
    def m(self):
        pass


def outer():
    from functools import lru_cache as tracked

    class Local:
        @tracked
        def m(self):
            pass

    return Local


class Plain:
    @tracked
    def m(self):
        pass
