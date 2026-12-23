<template LANG="HTML">
  <div v-pre>
    <div><Unused @save="hidden" /></div>
    <Unused @click="emit('fake')" />
  </div>
  <Unused v-pre @ignored="hidden"/>
  <input v-pre>
  <Child title="v-pre" @save="handle" />
</template>
<template lang="Pug">
  p.
    Badge shows some prose
    Unused(@save="hidden")
  script.
    Badge is also text
  style.
    Badge is a CSS selector
  | Badge is piped text
  div(v-pre)
    Unused(@save="hidden")
  section
    Badge(
      @submit="send"
    )
</template>
<template lang="unknown"><Unused/></template>
<script setup>
import Child from './Child.vue'
import Unused from './Unused.vue'
function hidden() {}
function handle() {}
function send() {}
</script>
