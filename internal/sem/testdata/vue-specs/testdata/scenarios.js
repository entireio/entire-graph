import { test, isBreached } from '../subject'
it('checks a nested assertion', () => {
  test()
  expect(() => isBreached()).toThrow()
})
export function buildData() {}
