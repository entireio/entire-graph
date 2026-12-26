<template>
  <Badge @ready="notify" />
  <Popup />
  <action-menu />
  <Notice />
  <Known />
</template>
<script>
import A from './Child.vue'
import B from './Panel.vue'

export default {
  components: {
    Badge: enabled ? A : B,
    badge: A,
    Popup: select(A, B),
    'action-menu': { render() { return null } },
    /* runtime */ Notice: widgets.Notice,
    Known: A
  },
  methods: {
    notify() {}
  }
}
</script>
