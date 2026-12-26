import { mount, shallowMount } from '@vue/test-utils'
import { watch } from 'vue'
import Panel from './Panel.vue'
import Other from './other/Panel.vue'
import { useDraft, createDraft, hidden, unused, unrelated } from './models'

function setup() {
  return /* helper result */ shallowMount(/* view */ Other)
  // Keep the mount as the last statement.
}

describe(/* group */ 'panel', /* suite */ () => {
  it(/* name */ 'handles comments', /* body */ () => {
    const wrapper = mount(/* rationale */ Panel)
    wrapper.vm.save()
    const other = setup()
    other.vm.save()
    watch(/* source */ () => useDraft(), /* deferred */ () => unused())
    watch(wrapper, /* handler */ () => createDraft(), /* options */ { immediate: true })
    wrapper.vm.$watch(/* key */ 'id', () => hidden(), /* options */ { immediate: true })
    watch(wrapper, /* handler */ () => unrelated(), /* options */ { immediate: false })
    mount({ mixins: [/* none */] })
  })
})
