import A from './Registered.vue'
import B from './Unused.vue'
app.component('badge', A)
app.component('Shared', A)
Vue.component('shared', B)
app.component('Shared', A)
app.component('button', B)
Vue.component('path', B)
// Vue.component('badge', B)
const text = "app.component('badge', B)"
app.component('Popup', A)
app.component('ActionMenu', A)
app.component('Notice', A)
import { Icon } from './NamedSource.vue'
app.component('GlobalIcon', Icon)
