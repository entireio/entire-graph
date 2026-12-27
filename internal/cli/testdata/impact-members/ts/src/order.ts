import { Customer, MAX_ITEMS } from "./index";
import { Audited } from "./audited";

export class Invoice {}

@Audited
export class Order {
  buyer: Customer;
  others: Customer[] = [];

  @Audited
  limit(): number {
    return MAX_ITEMS;
  }
}

export function makeInvoice() {
  return new Invoice();
}

export function typed(): Invoice {
  return new Invoice();
}
