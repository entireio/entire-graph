Use.raw, Use.explicit and Use.diamond each do `new Box(...)` and Box is
defined in the fixture, but no CONSTRUCTS edges to Box (or Box.Box) are
emitted. The same code without an explicit constructor does emit them, so
these edges are missing here.
