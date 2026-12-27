import type { Order } from "@api/client";
import { client } from "@api/client";

export async function submitOrder(order: Order): Promise<void> {
  await client.submit(order);
}
