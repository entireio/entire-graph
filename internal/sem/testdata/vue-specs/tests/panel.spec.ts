import { describe, test as check } from 'vitest'
import { mount as render } from '@vue/test-utils'
import View from '../Panel.vue'
import Other from '../other/Panel.vue'
import { useDraft as draft, usePanel as openPanel, unused, unrelated, hidden } from '../models'
import { makeDraft } from './fixtures'

function notCalled() {
  unrelated()
  return render(Other)
}
const setup = () => render(View)
describe('outer', () => {
  describe('inner', () => {
    check('edits', () => {
      const wrapper = setup()
      wrapper.vm.save()
      const { edit: change } = draft()
      change(makeDraft())
      const panel = openPanel()
      panel.save()
      const hidden = () => {}
      hidden()
      {
        const wrapper = fake()
        wrapper.vm.remove()
      }
    })
  })
})
