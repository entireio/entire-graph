<template>
  <Child />
</template>
<script lang="ts">
import { Component, Vue } from 'vue-property-decorator'
import Child from './Child.vue'

@Component({ components: { Child } })
export default class ClassUser extends Vue {}
</script>
