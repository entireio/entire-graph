<template lang="pug">
section
  //-
    Unused(@save="handle")

    Unused(@press="$emit('ghost')")
  // buffered
    Unused(@click="handle")
  Child(v-slot="{ send }" @open="start")
    button(@click="send")
  button(@click="send")
  li(v-for="({ save }, index) in rows" @click="save")
    button(@click="save()")
    button(@click="index")
  button(@click="save")
  textarea
    Unused(@save="handle")
</template>
<script setup>
import Child from './Child.vue'
import Unused from './Unused.vue'
function handle() {}
function save() {}
function index() {}
function send() {}
function start() {}
</script>
