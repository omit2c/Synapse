import { useState } from "react";
import { submitOrder as send } from "@orders";
import "./form.css";

export function CheckoutForm() {
  const [total] = useState(0);
  async function submit(event: { preventDefault(): void }) {
    event.preventDefault();
    await send({ id: "cart", total });
  }
  return (
    <form onSubmit={submit}>
      <button type="submit">Pay</button>
    </form>
  );
}
