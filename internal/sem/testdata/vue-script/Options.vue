<script>
export default {
  watch: {
    key: {
      handler: 'reload',
      immediate: true
    },
    sort: 'reload',
    other: { handler: dynamic }
  },
  computed: {
    visible() { return [] },
    count() { return this.visible.length },
    literal() { return 'this.visible.length' }
  },
  methods: {
    reload() {},
    dynamic() {}
  }
}
</script>
