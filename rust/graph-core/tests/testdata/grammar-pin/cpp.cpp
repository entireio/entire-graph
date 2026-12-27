// Valid C++ constructs that the pinned grammar must keep.
// pin: namespace pin
// pin: class pin.Box
// pin: enum pin.Color
// pin: field pin.Box.value_
// pin: field pin.Point.x
// pin: field pin.Point.y
// pin: function pin.add
// pin: method pin.Box.Box
// pin: method pin.Box.get
// pin: struct pin.Point
#include <vector>

namespace pin {

template <typename T>
class Box {
public:
    explicit Box(T value) : value_(value) {}
    T get() const { return value_; }
private:
    T value_;
};

struct Point {
    int x = 0;
    int y = 0;
};

enum class Color { Red, Green };

int add(int a, int b) { return a + b; }

auto twice = [](int x) { return x * 2; };

}  // namespace pin
