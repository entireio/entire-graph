export function close() {}
export function invoke(close) { close() }
export function nested(callback) {
  {
    const close = callback
    close()
  }
}
export function direct() { close() }
