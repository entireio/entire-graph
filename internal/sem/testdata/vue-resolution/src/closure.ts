import { remote as load } from './remote'

export function useLoader() {
  function run() { return load() }
  function load() { return 1 }
  return run
}

export function outside() { return load() }
