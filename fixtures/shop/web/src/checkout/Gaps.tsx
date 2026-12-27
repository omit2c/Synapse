import { submitOrder } from "@orders";
import { token } from "../../../../secrets/token";

const handlers: Record<string, () => void> = {
  pay: () => submitOrder({ id: "p", total: 0 }),
};

export function dispatch(name: string) {
  handlers[name]();
  legacyTrack(name);
  return import(name);
}

export function Banner() {
  return <Notice />;
}
