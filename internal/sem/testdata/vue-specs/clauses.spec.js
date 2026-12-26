import { useDraft, edit as update, View, inherited } from './clauses'
import { submit } from './plain'

it('uses the visible local declaration', () => {
  useDraft()
  update()
  submit()
  expect(() => View()).toThrow()
  inherited()
})
