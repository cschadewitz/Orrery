/** An order, and whether it costs anything. */
export interface Order {
  id: string;
  total_cents: number;
}

export function isFree(order: Order): boolean {
  return order.total_cents === 0;
}
