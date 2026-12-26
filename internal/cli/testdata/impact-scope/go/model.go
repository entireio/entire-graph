package model

type Customer struct{}

// Parameter and result names are not types.
type Named struct{ F func(Customer int) }
type Results struct{ R func() (Customer int) }

// Each of these holds Customer.
type Unnamed struct{ F func(Customer, chan int) }
type Mapped struct {
	F func(Customer, map[string]int)
}
type Variadic struct{ F func(xs ...Customer) }
type Nested struct{ F func(func(Customer)) }
type Grouped struct{ F func(a, b Customer) }
type Channel struct{ F func(c chan Customer) }
