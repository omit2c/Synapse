export interface Order {
  id: string;
  total: number;
}

function post(path: string, body: unknown): Promise<Response> {
  return fetch(path, { method: "POST", body: JSON.stringify(body) });
}

export const client = {
  submit(order: Order): Promise<Response> {
    return post("/orders", order);
  },
  cancel(id: string): Promise<Response> {
    return post(`/orders/${id}/cancel`, {});
  },
};
