import { useAccount } from './stores'
export function guard() {
  const session = useAccount()
  if (!session['ready']) session.reset()
}

namespace Tools {
  export function update() {}
}
export function run() {
  const account = useAccount()
  Tools.update()
  account.reset()
}
