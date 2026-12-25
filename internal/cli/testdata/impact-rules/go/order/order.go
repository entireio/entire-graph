package order

import m "example.invalid/shop/model"

type Customer struct{}

type Order struct {
	Buyer m.Customer
}

func Cap() int { return m.Limit }
