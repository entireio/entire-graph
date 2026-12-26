import { submit as saveDraft, publish as send } from './persist'
export function edit() { saveDraft(); send() }
