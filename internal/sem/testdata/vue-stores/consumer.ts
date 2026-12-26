import { useAccount, useQueue as makeQueue, useVariant } from './stores'
import { useChanged, useChoice, useDynamic, useSpread } from './drag'

export function conditional(flag: boolean) {
  const { begin } = useChoice(flag)
  begin()
  const variant = useVariant()
  variant.send()
}

export function outer() {
  function useAccount() { return 1 }
  function makeQueue() { return 2 }
  function sibling() { return useAccount() + makeQueue() }
  return sibling()
}

export function ordinaryImport() {
  return useAccount()
}
useAccount()

// A shadowing parameter in Demo.vue must not fall back to this function.
export function accountFactory() {}

export function overrides(key: string, replacement: () => void) {
  const spread = useSpread({ begin: replacement })
  spread.begin()
  spread.finish()
  const { beforeKey, discarded, retained } = useDynamic(key, replacement)
  beforeKey()
  discarded()
  retained()
}

export function changed(replacement: () => void, choice: any) {
  const drag = useChanged(replacement, choice)
  drag.begin()
  drag.finish()
  drag.update()
  drag.stable()
  drag.guarded()
  drag.nested()
  drag.iterated()
  drag.captured()
}
