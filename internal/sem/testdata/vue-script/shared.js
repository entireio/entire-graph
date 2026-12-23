import { clock } from './clock'
const helper = { unrelated() {} }
export default defineComponent({
  mixins: [clock],
  computed: {
    caption() {
      return this.format(this.minutes())
    }
  },
  methods: {
    format(value) {
      return String(value)
    },
    onHover() {}
  }
})
