import { remote as load } from './remote'
namespace N {
  export function load() { return 1 }
  export function run() { return load() }
}
