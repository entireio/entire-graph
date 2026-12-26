import { useState } from 'react'

// A string or comment that looks like a Vue import is not a dependency.
// import { ref } from 'vue'
export function useWidget() {
  const [user] = useState(null)
  function open() { return user }
  return { open, onChange: () => user }
}

const getters = { selected: item => item.active }
export default { getters }
