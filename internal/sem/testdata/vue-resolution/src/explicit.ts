import { get } from './sibling.ts'
import { post } from './Wrapper.vue'
export function fromSibling() { return get('/sibling-client') }
export function fromVue() { return post('/vue-client') }
