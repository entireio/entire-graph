package model

type Customer struct {
	Name string
}

type Order struct {
	Buyer *Customer
	Items []Customer
}

const MaxItems = 10

func Limit(o Order) int {
	return MaxItems
}
