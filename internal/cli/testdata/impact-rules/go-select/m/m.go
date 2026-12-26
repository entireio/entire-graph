package m

const Limit = 1

// A select receive and a type switch alias bind in their case.
func Received(ch chan int) int {
	select {
	case Limit := <-ch:
		return Limit
	}
}

func Switched(x any) any {
	switch Limit := x.(type) {
	case int:
		return Limit
	}
	return nil
}

func Plain() int { return Limit }
