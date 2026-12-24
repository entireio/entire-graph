// Valid Go constructs that the pinned grammar must keep.
// pin: field Circle.R
// pin: field Pair.Key
// pin: field Pair.Value
// pin: function Sum
// pin: method Circle.Area
// pin: method Pair.String
// pin: method Shape.Area
// pin: type Circle
// pin: type Number
// pin: type Pair
// pin: type Shape
// pin: variable Default
// pin: variable Limit
package pin

import "fmt"

type Number interface {
	~int | ~float64
}

type Pair[K comparable, V any] struct {
	Key   K
	Value V
}

func (p Pair[K, V]) String() string { return fmt.Sprint(p.Key) }

type Shape interface {
	Area() float64
}

type Circle struct{ R float64 }

func (c *Circle) Area() float64 { return 3.14 * c.R * c.R }

func Sum[T Number](xs ...T) (total T) {
	for _, x := range xs {
		total += x
	}
	return
}

const Limit = 3

var Default = Pair[string, int]{Key: "a", Value: 1}

type Alias = Circle
