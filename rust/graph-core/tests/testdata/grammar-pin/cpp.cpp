// Valid C++ constructs that the pinned grammar must keep.
// pin: class Box
// pin: enum Color
// pin: field Box.value_
// pin: field Point.x
// pin: field Point.y
// pin: function add
// pin: method Box.Box
// pin: method Box.get
// pin: struct Point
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
