import { shallowMount } from '@vue/test-utils'
import Panel from './Panel.vue'
import { hidden, unrelated } from './models'

describe('global test functions', function () {
  it('saves', function () {
    const view = shallowMount(Panel)
    view.vm.save()
    view.vm.save()
  })
  function local(it) {
    it('fake', () => hidden())
  }
  beforeEach(() => unrelated())
})
