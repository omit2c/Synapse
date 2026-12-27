import { execFileSync, spawn, type ChildProcess } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, rmSync, writeFileSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { expect, test as base, type Page } from "@playwright/test";

const BIN = process.env.SYNAPSE_BIN ?? fileURLToPath(new URL("../../target/debug/synapse", import.meta.url));
const FIXTURES = fileURLToPath(new URL("../../fixtures", import.meta.url));

// One service per test, on a scratch state dir and a copy of the fixtures,
// so edits made by one test never reach another.
type Service = {
  url: string;
  work: string;
  login(): string;
};

const SHOP_FORM = "web/src/checkout/CheckoutForm.tsx";
const SHOP_FORM_KEY = "ts:web/src/checkout/CheckoutForm#CheckoutForm";
const SHIPPING_APP = "fiori:app/webapp";

const test = base.extend<{ svc: Service }>({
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

async function signIn(page: Page, svc: Service) {
  await page.goto(svc.login());
  await page.goto(`${svc.url}/?r=1`);
}

async function register(page: Page, svc: Service, folder: string): Promise<string> {
  const response = await page.request.post(`${svc.url}/api/checkouts`, {
    headers: { Origin: svc.url },
    data: { root: join(svc.work, folder), workspace: "main" },
  });
  expect(response.ok(), await response.text()).toBeTruthy();
  return ((await response.json()) as { id: string }).id;
}

async function openView(page: Page, svc: Service, params: Record<string, string>) {
  await page.goto(`${svc.url}/?r=1#${new URLSearchParams(params)}`);
}

test("starts clean, asks for a folder, and makes no outside requests", async ({ page, svc }) => {
  const origins = new Set<string>();
  const problems: string[] = [];
  page.on("request", (request) => origins.add(new URL(request.url()).origin));
  page.on("console", (message) => {
    // React Three Fiber creates a THREE.Clock on start; three r188 warns about it. Not ours to change.
    // Without a graphics card, Chrome's own renderer reports how fast it is.
    const known = /^THREE\.Clock: This module has been deprecated|GL Driver Message \(OpenGL, Performance,/.test(message.text());
    if ((message.type() === "error" || message.type() === "warning") && !known) problems.push(message.text());
  });
  page.on("pageerror", (error) => problems.push(error.message));

  await signIn(page, svc);
  await expect(page.getByLabel("Folder")).toBeVisible();

  const headers = (await page.request.get(`${svc.url}/`)).headers();
  expect(headers["content-security-policy"]).toContain("default-src 'self'");

  await page.getByLabel("Folder").fill(join(svc.work, "shop"));
  await page.getByRole("button", { name: "Register" }).click();
  await expect(page.locator(".label", { hasText: "orders" })).toBeVisible();

  expect([...origins]).toEqual([new URL(svc.url).origin]);
  expect(problems).toEqual([]);
});

test("shop landscape shows the folders and the CheckoutForm source lines", async ({ page, svc }) => {
  await signIn(page, svc);
  const checkout = await register(page, svc, "shop");
  await openView(page, svc, { c: checkout });
  await expect(page.locator(".label", { hasText: "web/src/checkout" })).toBeVisible();
  await expect(page.locator(".label", { hasText: "orders" })).toBeVisible();

  await openView(page, svc, { c: checkout, in: SHOP_FORM, at: SHOP_FORM_KEY });
  const source = page.locator("ol.code");
  await expect(source).toHaveAttribute("start", "5");
  await expect(source).toContainText("export function CheckoutForm()");
  await expect(source).toContainText("</form>");
  await expect(page.locator("dd.path").last()).toHaveText("web/src/checkout/CheckoutForm.tsx:5-16");
});

test("trace of CheckoutForm reaches submitOrder and client, never legacy", async ({ page, svc }) => {
  await signIn(page, svc);
  const checkout = await register(page, svc, "shop");
  await openView(page, svc, { c: checkout, in: SHOP_FORM, trace: SHOP_FORM_KEY, at: SHOP_FORM_KEY });

  const outline = page.getByRole("listbox", { name: "Uses" });
  await expect(outline.getByText("submitOrder", { exact: true })).toBeVisible();
  await expect(outline.getByText("client", { exact: true })).toBeVisible();
  await expect(page.getByText("legacy")).toHaveCount(0);
});

test("a fact that uses and is used by another is listed on both sides", async ({ page, svc }) => {
  const loop = join(svc.work, "shop", "web", "src", "loop");
  mkdirSync(loop);
  writeFileSync(join(loop, "ping.ts"), 'import { pong } from "./pong";\nexport function ping() {\n  pong();\n}\n');
  writeFileSync(join(loop, "pong.ts"), 'import { ping } from "./ping";\nexport function pong() {\n  ping();\n}\n');
  await signIn(page, svc);
  const checkout = await register(page, svc, "shop");
  await openView(page, svc, { c: checkout, trace: "ts:web/src/loop/ping#ping" });

  for (const name of ["Uses", "Used by"]) {
    await expect(page.getByRole("listbox", { name, exact: true }).getByText("pong", { exact: true }).first()).toBeVisible();
  }
});

test("search leaves a trace, says when nothing fits, and closing the details returns the focus", async ({ page, svc }) => {
  await signIn(page, svc);
  const checkout = await register(page, svc, "shop");
  await openView(page, svc, { c: checkout, in: SHOP_FORM, trace: SHOP_FORM_KEY, at: SHOP_FORM_KEY });
  await expect(page.getByRole("listbox", { name: "Uses" })).toBeVisible();

  const search = page.getByRole("combobox", { name: "Find a fact or path" });
  await search.fill("nosuchthing");
  await expect(page.getByText("No results").first()).toBeVisible();
  await search.fill("submitOrder");
  await page.locator("#result-0").click();
  await expect(page).not.toHaveURL(/trace=/);
  await expect(page).toHaveURL(/submitOrder/);
  // A label outside the frame is not drawn, so this one shows that the map framed the new place.
  await expect(page.locator(".label", { hasText: "submitOrder" }).first()).toBeVisible();

  const chosen = page.locator('[role="option"][aria-selected="true"]');
  await expect(chosen).toBeFocused();
  await page.getByRole("button", { name: "Close" }).click();
  await expect(page.locator("aside.detail")).toHaveCount(0);
  expect(await page.evaluate(() => document.activeElement?.getAttribute("role"))).toBe("option");
});

test("shipping trace reaches ZSHIPMENT, never CRM, and says where it stops", async ({ page, svc }) => {
  await signIn(page, svc);
  const checkout = await register(page, svc, "shipping");
  await openView(page, svc, { c: checkout, in: "app/webapp/manifest.json", trace: SHIPPING_APP, at: SHIPPING_APP });

  await expect(page.getByText("ZSHIPMENT", { exact: true }).first()).toBeAttached();
  await expect(page.getByText("stops here").first()).toBeAttached();
  await expect(page.getByText("CRM")).toHaveCount(0);
});

test("keyboard-only path moves the selection and opens a fact", async ({ page, svc }) => {
  await signIn(page, svc);
  const checkout = await register(page, svc, "shop");
  await openView(page, svc, { c: checkout });

  await page.getByRole("option").first().focus();
  await page.keyboard.press("ArrowDown");
  await expect(page.locator('[role="option"][aria-selected="true"]')).toHaveCount(1);
  expect(await page.evaluate(() => document.activeElement?.getAttribute("role"))).toBe("option");
  await page.keyboard.press("Enter");
  await expect(page).toHaveURL(/in=/);
  await page.keyboard.press("Backspace");
  await expect(page).not.toHaveURL(/in=/);
});

test("back, forward and reload keep the view", async ({ page, svc }) => {
  await signIn(page, svc);
  const checkout = await register(page, svc, "shop");
  const crumbs = page.getByRole("navigation", { name: "Breadcrumb" });
  await openView(page, svc, { c: checkout, in: "api" });
  await expect(crumbs).toContainText("api");
  await openView(page, svc, { c: checkout, in: "web/src/checkout" });
  await expect(page).toHaveURL(/in=web(%2F|\/)src(%2F|\/)checkout/);
  await expect(crumbs).toContainText("checkout");

  await page.goBack();
  await expect(page).toHaveURL(/in=api/);
  await expect(crumbs).toContainText("api");
  await page.goForward();
  await expect(page).toHaveURL(/in=web(%2F|\/)src(%2F|\/)checkout/);
  await page.reload();
  await expect(crumbs).toContainText("checkout");
});

test("an edit to a fixture updates the view and keeps the selection", async ({ page, svc }) => {
  await signIn(page, svc);
  const checkout = await register(page, svc, "shop");
  await openView(page, svc, { c: checkout, in: SHOP_FORM, at: SHOP_FORM_KEY });
  await expect(page.locator("dd.path").last()).toHaveText("web/src/checkout/CheckoutForm.tsx:5-16");

  const file = join(svc.work, "shop", SHOP_FORM);
  writeFileSync(file, `// edited\n${readFileSync(file, "utf8")}`);

  await expect(page.locator("dd.path").last()).toHaveText("web/src/checkout/CheckoutForm.tsx:6-17");
  await expect(page.locator("aside.detail")).toContainText("CheckoutForm");
  await expect(page.locator("ol.code")).toHaveAttribute("start", "6");
});

test("reduced motion and no WebGL give the flat view with the same labels", async ({ page, svc }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.addInitScript(() => {
    const original = HTMLCanvasElement.prototype.getContext;
    HTMLCanvasElement.prototype.getContext = function (kind: string, ...rest: unknown[]) {
      if (kind === "webgl" || kind === "webgl2" || kind === "experimental-webgl") return null;
      return original.call(this, kind as "2d", ...(rest as []));
    } as typeof original;
  });
  await signIn(page, svc);
  const checkout = await register(page, svc, "shop");
  await openView(page, svc, { c: checkout });

  await expect(page.getByText("3D view is not available in this browser.")).toBeVisible();
  for (const name of ["api", "legacy", "orders", "web/src/checkout"]) {
    await expect(page.locator(".label", { hasText: name })).toBeVisible();
  }
  await expect(page.locator("canvas")).toHaveCount(0);
});

test("labels do not overlap, are at least 13 px, and the page does not scroll sideways", async ({ page, svc }) => {
  await signIn(page, svc);
  const checkout = await register(page, svc, "shop");
  const sizes = [
    { width: 1440, height: 900 },
    { width: 390, height: 844 },
  ];
  for (const size of sizes) {
    await page.setViewportSize(size);
    await openView(page, svc, { c: checkout });
    await expect(page.locator(".label", { hasText: "web/src/checkout" })).toBeVisible();

    const boxes = await page.locator(".label").evaluateAll((nodes) =>
      nodes.map((node) => {
        const rect = node.getBoundingClientRect();
        return {
          text: node.textContent,
          size: parseFloat(getComputedStyle(node).fontSize),
          left: rect.left,
          top: rect.top,
          right: rect.right,
          bottom: rect.bottom,
        };
      }),
    );
    for (const box of boxes) expect(box.size, `${box.text} at ${size.width}`).toBeGreaterThanOrEqual(13);
    for (let i = 0; i < boxes.length; i++) {
      for (let j = i + 1; j < boxes.length; j++) {
        const a = boxes[i];
        const b = boxes[j];
        const overlap = a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom;
        expect(overlap, `${a.text} overlaps ${b.text} at ${size.width}`).toBe(false);
      }
    }

    const widths = await page.evaluate(() => ({
      scroll: document.documentElement.scrollWidth,
      client: document.documentElement.clientWidth,
    }));
    expect(widths.scroll, `sideways scroll at ${size.width}`).toBeLessThanOrEqual(widths.client);
  }
});

test("HTML in a source file is shown as text, not rendered", async ({ page, svc }) => {
  const banner = join(svc.work, "shop", "web", "src", "banner", "Banner.tsx");
  mkdirSync(join(svc.work, "shop", "web", "src", "banner"), { recursive: true });
  writeFileSync(
    banner,
    `export function Banner() {\n  return <p dangerouslySetInnerHTML={{ __html: '<img src="x" onerror="window.hacked = true">' }} />;\n}\n`,
  );
  await signIn(page, svc);
  const checkout = await register(page, svc, "shop");
  await openView(page, svc, { c: checkout, in: "web/src/banner/Banner.tsx", at: "ts:web/src/banner/Banner#Banner" });

  await expect(page.locator("ol.code")).toContainText('onerror="window.hacked = true"');
  expect(await page.evaluate(() => (window as unknown as { hacked?: boolean }).hacked)).toBeUndefined();
  expect(await page.locator('img[src="x"]').count()).toBe(0);
});
