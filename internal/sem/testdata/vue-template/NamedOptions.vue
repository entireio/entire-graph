<template>
  <Badge />
  <Popup />
  <DefaultCard />
  <Notice />
</template>
<script>
import { Icon as SymbolIcon, default as Card } from './NamedSource.vue'
import * as Widgets from './NamedSource.vue'
const { Icon: Another } = require('./NamedSource.vue')
export default { components: { Badge: SymbolIcon, Popup: Widgets, Notice: Another, DefaultCard: Card } }
</script>
