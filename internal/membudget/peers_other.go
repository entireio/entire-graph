//go:build !linux && !darwin

package membudget

type peers struct{}

func join() peers        { return peers{} }
func (peers) count() int { return 1 }
func (peers) close()     {}
