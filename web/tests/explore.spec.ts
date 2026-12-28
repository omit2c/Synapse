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
    if (message.type() === "error" || message.type() === "warning") problems.push(message.text());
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
  // Shows that the map framed the new place.
  await expect(page.locator(".label", { hasText: "submitOrder" }).first()).toBeInViewport();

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

test("search says which SAP system a result is from", async ({ page, svc }) => {
  await signIn(page, svc);
  await openView(page, svc, { c: await register(page, svc, "shipping") });
  await page.getByRole("combobox", { name: "Find a fact or path" }).fill("acceptShipment");
  const results = page.getByRole("listbox", { name: "Search results" }).getByRole("option");
  await expect(results.filter({ hasText: "ERP · " }).first()).toBeVisible();
  await expect(results.filter({ hasText: "CRM · " }).first()).toBeVisible();
});

test("links that move data have their own line and can stand alone", async ({ page, svc }) => {
  await signIn(page, svc);
  const checkout = await register(page, svc, "shipping");
  const table = "sap:ERP/DATA/ZSHIPMENT";
  await openView(page, svc, { c: checkout, trace: table, at: table });
  const usedBy = page.getByRole("listbox", { name: "Used by" }).getByRole("option");
  await expect(page.locator("[data-moves]").first()).toBeAttached();
  await expect(usedBy.filter({ hasText: "handled-by" }).first()).toBeVisible();

  await page.getByRole("button", { name: "Data only" }).click();
  await expect(page).toHaveURL(/links=data/);
  await expect(usedBy.filter({ hasText: "handled-by" })).toHaveCount(0);
  await expect(usedBy.filter({ hasText: "service-binding" }).first()).toBeVisible();

  await page.goBack();
  await expect(page).not.toHaveURL(/links=data/);
  await expect(usedBy.filter({ hasText: "handled-by" }).first()).toBeVisible();
});

test("a route runs from a chosen fact to one found by search", async ({ page, svc }) => {
  await signIn(page, svc);
  const checkout = await register(page, svc, "shipping");
  await openView(page, svc, { c: checkout, in: "app/webapp/manifest.json", at: SHIPPING_APP });
  await page.getByRole("button", { name: "Route to…" }).click();
  const search = page.getByRole("combobox", { name: "Route from webapp to" });
  await expect(search).toBeFocused();
  await search.fill("ZSHIPMENT");
  await page.getByRole("listbox", { name: "Search results" }).getByRole("option").filter({ hasText: "erp/zshipment" }).click();

  await expect(page).toHaveURL(/to=sap/);
  const route = page.getByRole("listbox", { name: "Stations" }).getByRole("option");
  await expect(route.first()).toContainText("webapp");
  await expect(route.last()).toContainText("ZSHIPMENT");
  await expect(route.first()).toBeFocused();
  await expect(page.getByText("Each link is confirmed.")).toBeVisible();
  // The map shows the same stations, and the way to a chosen one is lit.
  await expect(page.locator(".station")).toHaveCount(await route.count());
  await route.last().click();
  await expect(page.locator(".station[data-lit]")).toHaveCount(await route.count());

  await openView(page, svc, { c: checkout, trace: SHIPPING_APP, to: "sap:CRM/DATA/ZSHIPMENT" });
  await expect(page.getByText("No route between acme.shipment and ZSHIPMENT.")).toBeVisible();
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

test("lines run from station to station, never behind another one, and stations keep apart", async ({ page, svc }) => {
  // A crowded folder: circles, links inside a column, and more lines than are shown at first.
  const crowd = join(svc.work, "shop", "crowd");
  mkdirSync(crowd);
  for (let i = 0; i < 14; i++) {
    const used = [1, 3, 4, 9].map((step) => (i + step) % 14);
    const imports = used.map((k) => `import { f${k} } from "./m${k}";\n`).join("");
    writeFileSync(join(crowd, `m${i}.ts`), `${imports}export function f${i}() {\n  ${used.map((k) => `f${k}();`).join(" ")}\n}\n`);
  }
  await signIn(page, svc);
  const shop = await register(page, svc, "shop");
  const shipping = await register(page, svc, "shipping");
  const views: Record<string, string>[] = [
    { c: shop },
    { c: shop, in: "crowd", at: "crowd/m3.ts" },
    { c: shop, in: "crowd" },
    { c: shipping, trace: SHIPPING_APP },
  ];
  for (const view of views) {
    await openView(page, svc, view);
    await expect(page.locator(".station").first()).toBeVisible();
    await expect(page.locator("[data-line]").first()).toBeAttached();
    const { wrong, lines, all } = await page.evaluate(() => {
      const stations = [...document.querySelectorAll<HTMLElement>(".station")].map((el) => ({
        name: el.title,
        l: el.offsetLeft,
        t: el.offsetTop,
        r: el.offsetLeft + el.offsetWidth,
        b: el.offsetTop + el.offsetHeight,
      }));
      const wrong: string[] = [];
      stations.forEach((a, i) =>
        stations.slice(i + 1).forEach((b) => {
          if (a.l < b.r && b.l < a.r && a.t < b.b && b.t < a.b) wrong.push(`${a.name} covers ${b.name}`);
        }),
      );
      const paths = [...document.querySelectorAll<SVGPathElement>("[data-line]")];
      for (const path of paths) {
        const length = path.getTotalLength();
        for (let at = 0; at <= length; at += 3) {
          const { x, y } = path.getPointAtLength(at);
          const hit = stations.find((s) => x > s.l + 1 && x < s.r - 1 && y > s.t + 1 && y < s.b - 1);
          if (hit) wrong.push(`line ${path.dataset.line} runs behind ${hit.name}`);
        }
      }
      const button = [...document.querySelectorAll("button")].map((el) => /^Show all (\d+) lines$/.exec(el.textContent ?? "")?.[1]).find(Boolean);
      return { wrong, lines: paths.length, all: button ? Number(button) : paths.length };
    });
    expect([...new Set(wrong)], JSON.stringify(view)).toEqual([]);
    if (view.in === "crowd") {
      expect(all).toBeGreaterThan(lines);
      if (view.at) continue;
      await page.getByRole("button", { name: /^Show all/ }).click();
      await expect(page.locator("[data-line]")).toHaveCount(all);
    }
  }
});

test("pointing at a line says what it stands for, and a chosen station lights its way", async ({ page, svc }) => {
  await signIn(page, svc);
  const checkout = await register(page, svc, "shop");
  await openView(page, svc, { c: checkout, in: SHOP_FORM, trace: SHOP_FORM_KEY });
  await expect(page.locator(".station").first()).toBeVisible();

  const point = await page.locator("[data-line='0']").evaluate((node) => {
    const path = node as SVGPathElement;
    const { x, y } = path.getPointAtLength(path.getTotalLength() / 2).matrixTransform(path.getScreenCTM()!);
    return { x, y };
  });
  await page.mouse.move(point.x, point.y);
  await expect(page.getByText(/^CheckoutForm uses submitOrder · calls, seen in/)).toBeVisible();

  await page.locator(".station", { hasText: "post" }).click();
  await expect(page).toHaveURL(/at=.*post/);
  await page.mouse.move(400, 20);
  // CheckoutForm, submitOrder, client.submit, post.
  await expect(page.locator(".station[data-lit]")).toHaveCount(4);
});

test("stations keep readable names, do not overlap, and the page does not scroll sideways", async ({ page, svc }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await signIn(page, svc);
  const checkout = await register(page, svc, "shop");
  for (const size of [{ width: 1440, height: 900 }, { width: 390, height: 844 }]) {
    await page.setViewportSize(size);
    await openView(page, svc, { c: checkout });
    for (const name of ["api", "legacy", "orders", "web/src/checkout"]) {
      const label = page.locator(".label").getByText(name, { exact: true });
      await expect(label).toBeInViewport({ ratio: 0.99 });
      const shown = await label.evaluate((node) => {
        const style = getComputedStyle(node);
        return { size: parseFloat(style.fontSize) * parseFloat(style.getPropertyValue("--k")), cut: node.scrollWidth > node.clientWidth };
      });
      expect(shown.size, `${name} at ${size.width}`).toBeGreaterThanOrEqual(12.9);
      expect(shown.cut, `${name} is cut at ${size.width}`).toBe(false);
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
