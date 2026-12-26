import { remote as run } from './lib'
{
  function run() {}
  function inside() { run() }
  run()
}
export function outside() { run() }
run()
