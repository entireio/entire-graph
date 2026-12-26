<template>
  <button @click="save" />
  <button @click="open()" />
  <button @click="blocked" />
  <button @click="props" />
  <button @click="cancel" />
</template>
<script>
function setupSave() {}
function methodSave() {}
export default {
  methods: {
    save: methodSave,
    open() {},
    blocked() {},
    props: methodSave,
    cancel() {}
  },
  setup(props) {
    function setupOpen() {}
    return { save: setupSave, open: setupOpen, blocked: props.blocked, props }
  }
}
</script>
