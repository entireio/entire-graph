import { remote as load } from './lib'
namespace N {
  export function load() {}
  export function localCaller() { load() }
}
export function importedCaller() { load() }
