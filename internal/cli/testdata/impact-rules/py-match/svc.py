def tracked(fn):
    return fn


def outer(x):
    match x:
        case {"decorator": tracked}:

            class Local:
                @tracked
                def m(self):
                    pass

            return Local


class Plain:
    @tracked
    def m(self):
        pass
