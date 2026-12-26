import { LIMIT } from './values';

// None of these reads LIMIT.
export function Attr() { return <div LIMIT />; }
export function Key() { return { LIMIT: 1 }; }
export function Label() { LIMIT: for (;;) { break LIMIT; } }
export function Member(o: { LIMIT: number }) { return o.LIMIT; }
export function Typed(): typeof LIMIT { return 3; }

// These do.
export function Read() { return <div title={String(LIMIT)} />; }
export function Shorthand() { return { LIMIT }; }
