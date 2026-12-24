// Valid TypeScript constructs that the pinned grammar must keep.
// pin: class Base
// pin: class Circle
// pin: enum Color
// pin: field Base.#secret
// pin: function assertIsString
// pin: function double
// pin: function external
// pin: function sum
// pin: function unit
// pin: interface Shape
// pin: method Base.area
// pin: method Base.constructor
// pin: method Base.create
// pin: method Base.size
// pin: method Circle.area
// pin: type Id
export interface Shape {
  area(): number;
}

export type Id = string | number;

export enum Color { Red, Green }

export abstract class Base<T> implements Shape {
  #secret = 1;
  constructor(protected readonly value: T) {}
  abstract area(): number;
  static create(): void {}
  get size(): number { return this.#secret; }
}

export class Circle extends Base<number> {
  override area(): number { return this.value satisfies number; }
}

export function sum(...xs: number[]): number {
  return xs.reduce((a, b) => a + b, 0);
}

export const double = (x: number): number => x * 2;

namespace Geometry {
  export function unit(): number { return 1; }
}

declare module "pin" {
  export function external(): void;
}

function assertIsString(x: unknown): asserts x is string {}
