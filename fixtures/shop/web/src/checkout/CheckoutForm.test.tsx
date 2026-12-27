import { submitOrder } from "@orders";

test("submitOrder posts the order", async () => {
  await submitOrder({ id: "A1", total: 10 });
});
