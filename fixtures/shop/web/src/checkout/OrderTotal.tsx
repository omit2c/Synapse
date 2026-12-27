import { client } from "@api/client";

export function OrderTotal({ id }: { id: string }) {
  return <span onClick={() => client.cancel(id)}>Cancel</span>;
}
