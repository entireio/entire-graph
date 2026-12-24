// Valid JavaScript constructs that the pinned grammar must keep.
// pin: class Store
// pin: field Store.instance
// pin: function load
// pin: function main
// pin: function parse
// pin: method Store.add
// pin: method Store.stream
import fs from "fs";

export class Store {
  #items = [];
  static instance = null;
  add(item) { this.#items.push(item); }
  async *stream() { yield* this.#items; }
}

export function load(path) {
  return fs.readFileSync(path, "utf8");
}

export const parse = async (text) => JSON.parse(text ?? "{}");

function* counter() { yield 1; }

const api = {
  get(url) { return url?.trim(); },
};

export default function main() { return load("x"); }
