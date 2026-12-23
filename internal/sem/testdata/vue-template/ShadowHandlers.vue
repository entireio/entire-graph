<template>
  <button @click="save" />
  <button @click="submit" />
  <button @click="close" />
  <button @click="cancel" />
  <button @click="ready" />
</template>
<script>
function save() {}
function send() {}
function close() {}
function cancel() {}
function ready() {}
export default {
  setup(props) {
    const { save, controls: { submit: send }, cancel = null } = props
    const [close] = props.callbacks
    return { save, submit: send, close, cancel, ready }
  }
}
</script>
