import { instrument as tracked, Customer as Buyer, LIMIT as MAX } from './deco';
import * as d from './deco';
import logged from './logged';
import { inject as tracked2 } from 'outside-lib';
import { measured } from './barrel';

export class Svc {
  buyer: Buyer;

  @tracked
  aliased(): number { return MAX; }

  @d.instrument
  namespaced(): void {}

  @logged
  defaulted(): void {}

  buyers: Array<Buyer>;

  @tracked2
  external(): void {}

  @measured
  reexported(): void {}
}
