function useDraft() {}
function localEdit() {}
export {
  useDraft,
  localEdit /* implementation */ as edit,
}
export class View {}
// export { localEdit as inherited }
const note = 'export { useDraft as inherited }'
export * from './fallback'
export { helper as default } from './subject'
