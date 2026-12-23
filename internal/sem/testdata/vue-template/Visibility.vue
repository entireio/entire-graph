<template>
  <button @click="save" />
  <button @click="hidden()" />
  <button @click="aliasOnly" />
  <button @click="published" />
  <button @click="direct" />
  <button @click="wired" />
  <button @click="renamed" />
  <button @click="inside" />
  <button @click="returned" />
  <button @click="internal" />
  <button @click="created" />
  <button @click="props" />
  <span :title="$options.title()" />
  <button @click="title" />
</template>
<script>
import { defineComponent } from 'vue'
function save() {}
function hidden() {}
function aliasOnly() {}
function wired() {}
function asMethod() {}
function props() {}
export default defineComponent({
  data() { return { save: console.log } },
  created() {},
  title() { return 'Visible through $options' },
  methods: {
    direct() {},
    wired,
    renamed: asMethod
  },
  setup(props) {
    function inside() {}
    function internal() {}
    function localAlias() {}
    return { inside, returned: localAlias, published: aliasOnly, props }
  }
})
</script>
