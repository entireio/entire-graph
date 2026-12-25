package m

const Limit = 3

type S struct{ Limit int }

// A struct key and a label name no constant.
func Keyed() S { return S{Limit: 1} }

func Label() {
Limit:
	for {
		break Limit
	}
}

func Plain() int { return Limit }

// A map key is a value.
func Mapped() map[int]int { return map[int]int{Limit: 0} }
