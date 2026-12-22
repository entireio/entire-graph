import helper from './subject'
import { test as validate, pagination, afterSave } from './subject'
import { shallowMount } from '@vue/test-utils'
import store from './store'
import { useDraft } from './barrel'
import { buildData } from './testdata/scenarios'

it('selects the right export', () => {
  helper()
  validate()
  const wrapper = shallowMount(/* options */ { mixins: [/* single */ pagination /* end */] })
  wrapper.vm.nextPage()
  store.actions.save()
  Promise.resolve().then(() => afterSave())
  useDraft()
  buildData()
})
