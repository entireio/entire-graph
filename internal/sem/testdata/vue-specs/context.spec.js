import { effectScope, nextTick } from 'vue'
import { waitFor } from '@testing-library/vue'
import { mount } from '@vue/test-utils'
import { helper as launch, Form as View } from './renamed'
import { test as validate } from './subject'
import { useDraft, createDraft, unused } from './models'

const withSetup = run => run()
it('runs helpers in context', async () => {
  launch()
  mount(View)
  effectScope().run(() => useDraft())
  withSetup(() => createDraft())
  await nextTick(() => unused())
  await waitFor(() => validate())
})
