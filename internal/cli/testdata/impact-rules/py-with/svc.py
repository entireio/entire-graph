def tracked(fn):
    return fn


def outer(cm):
    with cm as tracked:

        class Local:
            @tracked
            def m(self):
                pass

        return Local


class Plain:
    @tracked
    def m(self):
        pass
