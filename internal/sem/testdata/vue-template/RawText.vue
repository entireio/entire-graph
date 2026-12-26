<template>
  <textarea @input="update">
    <Unused @save="save" />
    </textarea-extra><Unused @wrong="save" />
    <!-- </template> <Unused @click="save" />
  </textarea>
  <title><Unused @save="save" /></title>
  <style><Unused @save="save" /></style>
  <script><Unused @save="save" /></script>
  <iframe><Unused @save="save" /></iframe>
  <noscript><Unused @save="save" /></noscript>
  <textarea v-pre><Unused @save="save" /></textarea>
  <Child @pick="choose" />
</template>
<script setup>
import Unused from './Unused.vue'
import Child from './Child.vue'
function save() {}
function update() {}
function choose() {}
</script>
