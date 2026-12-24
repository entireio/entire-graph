# Valid Python constructs that the pinned grammar must keep.
# pin: class Box
# pin: class Point
# pin: function decorated
# pin: function handle
# pin: function main
# pin: method Box.__init__
# pin: method Box.fetch
# pin: method Point.norm
from dataclasses import dataclass
from typing import Generic, TypeVar

T = TypeVar("T")


@dataclass(frozen=True)
class Point:
    x: int
    y: int = 0

    @property
    def norm(self) -> float:
        return (self.x ** 2 + self.y ** 2) ** 0.5


class Box(Generic[T]):
    def __init__(self, value: T) -> None:
        self.value = value

    async def fetch(self) -> T:
        return self.value


def handle(command):
    match command:
        case {"action": "go", **rest}:
            return rest
        case [first, *others]:
            return first
        case _:
            return None


async def main(*args, **kwargs) -> None:
    if (n := len(args)) > 1:
        print(f"{n=}")


def decorated(func):
    return func
