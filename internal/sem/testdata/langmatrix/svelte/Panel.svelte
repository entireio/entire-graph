<script lang="ts">
  import Row, { double } from './Row.svelte'
  function calculate(amount: number) {
    return double(amount)
  }
</script>
<Row />
