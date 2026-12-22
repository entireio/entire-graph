import { ref } from 'vue'

export function useDrag() {
  const active = ref(false)
  function startDrag() { active.value = true }
  const cancel = () => { active.value = false }
  function internal() { if (active.value) return { begin: cancel } }
  return { begin: startDrag, cancel, finish() { active.value = false } }
}

export function useChoice(flag) {
  function alternative() {}
  function ordinary() {}
  if (flag) return { begin: alternative }
  return { begin: ordinary }
}

export function useSpread(overrides) {
  function initial() {}
  function finalAction() {}
  return { begin: initial, ...overrides, finish: finalAction }
}

export function useDynamic(key, replacement) {
  function beforeKey() {}
  function discarded() {}
  function retained() {}
  return { beforeKey, [key]: replacement, discarded, retained, 'discarded': replacement }
}

export function useChanged(replacement, choice) {
  let begin = () => {}
  let finish = () => {}
  function move() {}
  const stable = () => {}
  function guarded() {}
  function nested() {}
  function iterated() {}
  function captured() {}
  function helper(guarded) {
    guarded = null
    captured = replacement
  }
  { let nested; nested = replacement }
  for (let iterated of choice) iterated = null
  begin = replacement
  if (choice) move = replacement
  ;({ action: finish } = choice)
  stable.label = 'ready'
  return { begin, finish, update: move, stable, guarded, nested, iterated, captured }
}
