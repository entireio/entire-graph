import run from './overlap'
import { load, run as alias } from './overlap'
export function useScopedLoader(flag) {
  if (flag) {
    function load() {}
    function inside() { return load() }
  }
  function outside() { return load() }
  return outside
}
export function request() { run() }
export function named() { alias() }
