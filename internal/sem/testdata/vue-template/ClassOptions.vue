<template>
  <Badge />
  <Unused />
</template>
<script lang="ts">
import { Options, Vue } from 'vue-class-component'
import Panel from './Panel.vue'
import Unused from './Unused.vue'

@Options({ components: { Unused } })
export class Sibling extends Vue {}

@Other({ components: { Unused } })
@Options({ components: { Badge: Panel } })
export default class ClassOptions extends Vue {}
</script>
