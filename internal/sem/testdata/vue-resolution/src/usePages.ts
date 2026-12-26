export function usePages() {
  function next() {
    return goTo(2)
  }
  function goTo(n: number) { return n }
  return next
}
export function unrelated() {
  return goTo(0)
}
export function lazy() {
  return import(/* webpackChunkName: "dialog", test: ")" */ '@/Dialog.vue')
}
export function dynamic(name: string) {
  return import(/* webpackIgnore: true */ name)
}
