import { defineStore } from 'pinia'
export const usePanel = defineStore('panel', {
  actions: {
    save() {}
  }
})
export function useDraft() {
  function edit() {}
  return { edit }
}
export function unused() {}
export function unrelated() {}
export function hidden() {}
export const useSettings = defineStore('settings', {
  actions: {
    persist() {}
  }
})
export function createDraft() {}
export function inspectDraft() {}

type DraftSource = typeof import('./subject')
export const firstDraft = (a, b) => [a, b],
  /* sibling */ secondDraft = () => ({ a: 1, b: 2 })
export let firstCheck = () => 1, secondCheck = () => 2
export var firstSave = () => 1, secondSave = () => 2
const privateFirst = () => {}, privateSecond = () => {}
