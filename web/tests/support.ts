import { execFileSync, spawn, type ChildProcess } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { expect, test as base, type Page } from "@playwright/test";

const BIN = process.env.SYNAPSE_BIN ?? fileURLToPath(new URL("../../target/debug/synapse", import.meta.url));
const FIXTURES = fileURLToPath(new URL("../../fixtures", import.meta.url));

// The fixture and the helpers that both browser specs use. One service per test, on a scratch state
// dir and a copy of the fixtures, so edits made by one test never reach another.
export type Service = {
  url: string;
  work: string;
  login(): string;
};

export const SHOP_FORM = "web/src/checkout/CheckoutForm.tsx";
export const SHOP_FORM_KEY = "ts:web/src/checkout/CheckoutForm#CheckoutForm";
export const SHIPPING_APP = "fiori:app/webapp";

export const test = base.extend<{ svc: Service }>({
  svc: async ({}, use) => {
    const root = mkdtempSync(join(tmpdir(), "synapse-web-"));
    const state = join(root, "state");
    const work = join(root, "work");
    mkdirSync(state);
    cpSync(FIXTURES, work, { recursive: true });
    const env = { ...process.env, SYNAPSE_STATE_DIR: state };
    const child: ChildProcess = spawn(BIN, ["serve", "--port", "0"], { env, stdio: ["ignore", "pipe", "pipe"] });
    const url = await new Promise<string>((resolve, reject) => {
      let out = "";
      child.stdout?.on("data", (chunk: Buffer) => {
        out += chunk.toString();
        const match = out.match(/listening on (http:\/\/127\.0\.0\.1:\d+)/);
        if (match) resolve(match[1]);
      });
      child.on("exit", (code) => reject(new Error(`serve exited with ${code}`)));
    });
    const exited = new Promise<void>((resolve) => child.on("exit", () => resolve()));
    try {
      await use({
        url,
        work,
        login: () => execFileSync(BIN, ["login"], { env, encoding: "utf8" }).trim(),
      });
    } finally {
      child.kill();
      await exited;
      rmSync(root, { recursive: true, force: true });
    }
  },
});

export async function signIn(page: Page, svc: Service) {
  await page.goto(svc.login());
  await page.goto(`${svc.url}/?r=1`);
}

export async function register(page: Page, svc: Service, folder: string): Promise<string> {
  const response = await page.request.post(`${svc.url}/api/checkouts`, {
    headers: { Origin: svc.url },
    data: { root: join(svc.work, folder), workspace: "main" },
  });
  expect(response.ok(), await response.text()).toBeTruthy();
  return ((await response.json()) as { id: string }).id;
}

export async function openView(page: Page, svc: Service, params: Record<string, string>) {
  await page.goto(`${svc.url}/?r=1#${new URLSearchParams(params)}`);
}
