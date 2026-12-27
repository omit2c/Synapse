import { submitOrder } from "@orders";

export function Panel({ submitOrder }: { submitOrder: () => void }) {
  return <button onClick={submitOrder}>Send</button>;
}
