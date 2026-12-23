export default function Heading() { return null }
export function Child() { return null }
export const Label = () => null
export function Unused() { return null }
export class Item {}
export function Ambiguous() { return null }
function Private() { return null }
// export function Private() {}
function Hidden() { return null }
const docs = 'export function Hidden() {}'
export class Menu {
  static Entry() { return null }
  static Button = () => null
  Instance() { return null }
}
export const First = () => { const x = 1; return x },
  Second = () => null, Third = () => null
const Unlisted = () => null, Other = () => null
