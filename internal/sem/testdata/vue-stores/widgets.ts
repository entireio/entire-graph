import { useWidget } from './hooks'
export function renderWidget() {
  const widget = useWidget()
  widget.onChange()
  widget.open()
}
