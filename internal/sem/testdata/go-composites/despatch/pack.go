package despatch

import goods "parcels/stock"

type Item struct{ Weight int }

var Initial = goods.Item{Weight: 1}

func Weigh() int {
	p := Item{Weight: 6}
	return p.Weight
}

func (Item) Pack() any {
	return &Batch[goods.Item]{First: goods.Item{Weight: Weigh()}}
}

func Empty() any {
	// Item{} and goods.Item{} do not occur in expressions here.
	_ = "Batch[Item]{}"
	return []Item{}
}
