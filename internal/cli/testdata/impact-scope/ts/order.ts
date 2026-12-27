import * as ns from './customer';

class Customer {}

export class Imported {
  buyer: ns.Customer;
}

export class Local {
  buyer: Customer;
}

export class Callback {
  on: (Customer: number) => void;
}

export class Keyed {
  index: { Customer: number };
}
