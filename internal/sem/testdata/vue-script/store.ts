import { defineStore } from 'pinia'
export interface Credentials { email: string }
export const useAccount = defineStore('account', {})
export const unrelated = {}
