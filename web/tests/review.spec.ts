import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { expect, type Page } from "@playwright/test";
import { SHOP_FORM, SHOP_FORM_KEY, openView, register, signIn, test, type Service } from "./support";

const ORDER_FILE = "orders/submitOrder.ts";
const ORDER_KEY = "ts:orders/submitOrder#submitOrder";
const SAVED = "Retries are missing here";

type Listed = {
  id: string;
  kind: "note" | "feature";
  title?: string;
  body: string;
  revision: string;
  shared?: string;
  blocked?: string;
  stale?: boolean;
  about: { at?: string; key?: string; changed?: boolean; missing?: boolean }[];
};

type Listing = { records: Listed[]; incoming?: Listed[]; invalid?: { file: string; reason: string }[] };

function shop(svc: Service, ...parts: string[]): string {
  return join(svc.work, "shop", ...parts);
}

async function listing(page: Page, svc: Service): Promise<Listing> {
  const response = await page.request.get(`${svc.url}/api/knowledge?path=${encodeURIComponent(shop(svc))}&workspace=main`);
  expect(response.ok(), await response.text()).toBeTruthy();
  return (await response.json()) as Listing;
}

async function write(page: Page, svc: Service, route: string, data: unknown): Promise<{ id: string; revision: string }> {
  const response = await page.request.post(`${svc.url}/api/knowledge/${route}`, { headers: { Origin: svc.url }, data });
  expect(response.ok(), await response.text()).toBeTruthy();
  return (await response.json()) as { id: string; revision: string };
}

/** A note on a fact, written through the service, so a test starts from a known state. */
function note(page: Page, svc: Service, body: string) {
  return write(page, svc, "save", { path: shop(svc), workspace: "main", kind: "note", body, about: [SHOP_FORM_KEY], by: "web" });
}

async function exported(page: Page, svc: Service, id: string, revision: string) {
  await write(page, svc, "export", { path: shop(svc), workspace: "main", records: [{ id, revision }] });
}

function sharedFile(svc: Service, id: string): string {
  return shop(svc, ".synapse", "knowledge", `${id}.json`);
}

async function addNote(page: Page, text: string) {
  await page.getByRole("button", { name: "Add note" }).click();
  await page.getByLabel("Note", { exact: true }).fill(text);
  await page.getByRole("button", { name: "Save" }).click();
  await expect(page.locator("aside.detail article")).toContainText(text);
}

test("a note is seen on its fact, edited, and still there after a reload", async ({ page, svc }) => {
  await signIn(page, svc);
  const checkout = await register(page, svc, "shop");
  await openView(page, svc, { c: checkout, in: SHOP_FORM, at: SHOP_FORM_KEY });
  const detail = page.locator("aside.detail");

  await addNote(page, SAVED);
  await page.getByRole("button", { name: "Edit" }).click();
  await page.getByLabel("Note", { exact: true }).fill("Retries are missing on this path");
  await page.getByRole("button", { name: "Save" }).click();
  await expect(detail).toContainText("Retries are missing on this path");

  await page.reload();
  await expect(page.locator("aside.detail")).toContainText("Retries are missing on this path");
});

test("a feature takes a second fact, and both facts show it", async ({ page, svc }) => {
  await signIn(page, svc);
  const checkout = await register(page, svc, "shop");
  await openView(page, svc, { c: checkout, in: SHOP_FORM, at: SHOP_FORM_KEY });

  await page.getByRole("button", { name: "Add to feature" }).click();
  await page.getByLabel("Title").fill("Checkout");
  await page.getByLabel("Text (optional)").fill("From the form to the order.");
  await page.getByRole("button", { name: "Save" }).click();
  await expect(page.locator("aside.detail")).toContainText("From the form to the order.");

  await openView(page, svc, { c: checkout, in: ORDER_FILE, at: ORDER_KEY });
  await page.getByRole("button", { name: "Add to feature" }).click();
  await page.getByLabel("Feature", { exact: true }).selectOption({ label: "Checkout" });
  await expect(page.getByLabel("Text (optional)")).toHaveCount(0);
  await page.getByRole("button", { name: "Save" }).click();
  await expect(page.locator("aside.detail")).toContainText("From the form to the order.");

  const feature = (await listing(page, svc)).records.find((record) => record.kind === "feature");
  expect(feature?.about.map((about) => about.key).sort()).toEqual([ORDER_KEY, SHOP_FORM_KEY].sort());
});

test("the cited file changes, the note says so, and Still true clears it", async ({ page, svc }) => {
  await signIn(page, svc);
  const checkout = await register(page, svc, "shop");
  await openView(page, svc, { c: checkout, in: SHOP_FORM, at: SHOP_FORM_KEY });
  await addNote(page, SAVED);

  const file = shop(svc, SHOP_FORM);
  writeFileSync(file, `// edited\n${readFileSync(file, "utf8")}`);
  const detail = page.locator("aside.detail");
  await expect(detail).toContainText("A file it cites changed.");

  await page.getByRole("button", { name: "Still true" }).click();
  await expect(detail).not.toContainText("A file it cites changed.");
  await expect(page.getByRole("button", { name: "Still true" })).toHaveCount(0);
});

test("export lists the files, writes them, and the file exists", async ({ page, svc }) => {
  await signIn(page, svc);
  const checkout = await register(page, svc, "shop");
  const { id } = await note(page, svc, SAVED);
  await openView(page, svc, { c: checkout, review: "1" });

  await page.getByRole("checkbox").check();
  await page.getByRole("button", { name: "Export" }).click();
  await expect(page.getByText(`.synapse/knowledge/${id}.json`)).toBeVisible();
  await page.getByRole("button", { name: "Write files" }).click();

  await expect(page.getByRole("status").filter({ hasText: "Written to" })).toHaveText("Written to .synapse/knowledge. Commit them yourself.");
  expect(existsSync(sharedFile(svc, id))).toBe(true);
});

test("a blocked note has no check box and says why", async ({ page, svc }) => {
  await signIn(page, svc);
  const checkout = await register(page, svc, "shop");
  await note(page, svc, "password=hunter2hunter2");
  await openView(page, svc, { c: checkout, review: "1" });

  const item = page.locator("article", { hasText: "Cannot be shared" });
  await expect(item).toContainText("Cannot be shared: body holds something that looks like a secret");
  await expect(item.getByRole("checkbox")).toHaveCount(0);
});

test("a changed file is offered, and Use theirs takes its text", async ({ page, svc }) => {
  await signIn(page, svc);
  const checkout = await register(page, svc, "shop");
  const { id, revision } = await note(page, svc, SAVED);
  await exported(page, svc, id, revision);

  const file = sharedFile(svc, id);
  const shared = JSON.parse(readFileSync(file, "utf8")) as { body: string };
  shared.body = "Retries are missing on the checkout path.";
  writeFileSync(file, `${JSON.stringify(shared, null, 2)}\n`);

  await openView(page, svc, { c: checkout, review: "1" });
  const item = page.locator("article", { hasText: "Changed in the project" });
  await expect(item.getByRole("region", { name: "Yours" })).toContainText(SAVED);
  await expect(item.getByRole("region", { name: "From the project" })).toContainText("Retries are missing on the checkout path.");
  await item.getByRole("button", { name: "Use theirs" }).click();

  await expect(page.getByText("Changed in the project")).toHaveCount(0);
  const after = (await listing(page, svc)).records.find((record) => record.id === id);
  expect(after?.body).toBe("Retries are missing on the checkout path.");
});

test("both sides changed, and Keep mine keeps the local text for export", async ({ page, svc }) => {
  await signIn(page, svc);
  const checkout = await register(page, svc, "shop");
  const { id, revision } = await note(page, svc, SAVED);
  await exported(page, svc, id, revision);

  const file = sharedFile(svc, id);
  const shared = JSON.parse(readFileSync(file, "utf8")) as { body: string };
  shared.body = "Retries are missing on the checkout path.";
  writeFileSync(file, `${JSON.stringify(shared, null, 2)}\n`);
  await write(page, svc, "save", { path: shop(svc), workspace: "main", id, revision, body: "Retries are missing on this path" });

  await openView(page, svc, { c: checkout, review: "1" });
  const item = page.locator("article", { hasText: "Changed on both sides" });
  await expect(item.getByRole("region", { name: "Yours" })).toContainText("Retries are missing on this path");
  await item.getByRole("button", { name: "Keep mine" }).click();

  await expect(page.getByText("Changed on both sides")).toHaveCount(0);
  await expect(page.locator("article", { hasText: "Changed here, not exported yet" })).toContainText("Retries are missing on this path");
});

test("a form belongs to its fact, and an edit never overwrites a change it did not see", async ({ page, svc }) => {
  await signIn(page, svc);
  const checkout = await register(page, svc, "shop");
  const { id, revision } = await note(page, svc, SAVED);
  await openView(page, svc, { c: checkout, in: ORDER_FILE, at: ORDER_KEY });
  await page.getByRole("button", { name: "Add note" }).click();
  await page.getByLabel("Note", { exact: true }).fill("Meant for the order");
  await page.evaluate((hash) => (location.hash = hash), new URLSearchParams({ c: checkout, in: SHOP_FORM, at: SHOP_FORM_KEY }).toString());
  const detail = page.locator("aside.detail");
  await expect(detail).toContainText(SAVED);
  await expect(page.getByLabel("Note", { exact: true })).toHaveCount(0);

  await page.getByRole("button", { name: "Edit" }).click();
  await page.getByLabel("Note", { exact: true }).fill("My own text");
  await write(page, svc, "save", { path: shop(svc), workspace: "main", id, revision, body: "Written on the command line" });
  // The page reads the records again when it is shown, while the form is open.
  await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
  await expect(detail).toContainText("Written on the command line");
  await page.getByRole("button", { name: "Save" }).click();
  await expect(detail.getByRole("alert")).toContainText("changed since it was read");
  await expect(page.getByLabel("Note", { exact: true })).toHaveValue("My own text");
  expect((await listing(page, svc)).records[0].body).toBe("Written on the command line");
  await page.getByRole("button", { name: "Save" }).click();
  await expect(page.getByLabel("Note", { exact: true })).toHaveCount(0);
  expect((await listing(page, svc)).records[0].body).toBe("My own text");
});

test("a new record is imported and forgotten, and the focus is never lost", async ({ page, svc }) => {
  await signIn(page, svc);
  // This root holds one folder, which the map opens by itself.
  const root = shop(svc, "web");
  const checkout = await register(page, svc, "shop/web");
  const key = "ts:src/checkout/CheckoutForm#CheckoutForm";
  const place = { path: root, workspace: "main" };
  const { id, revision } = await write(page, svc, "save", { ...place, kind: "note", body: SAVED, about: [key], by: "mia" });
  await write(page, svc, "export", { ...place, records: [{ id, revision }] });
  await write(page, svc, "forget", { ...place, id });

  await openView(page, svc, { c: checkout, review: "1" });
  const heading = page.getByRole("heading", { name: "Knowledge" });
  await expect(page.getByRole("navigation", { name: "Breadcrumb" })).toContainText("checkout");
  await expect(page.locator("article", { hasText: "New from the project" })).toContainText("written by mia");
  await page.getByRole("button", { name: "Import" }).click();
  await expect(page.getByRole("button", { name: "Import" })).toHaveCount(0);
  await expect(page.locator("article")).toContainText(SAVED);
  await expect(heading).toBeFocused();

  await page.getByRole("button", { name: "Forget" }).click();
  await expect(page.getByRole("button", { name: "Cancel" })).toBeFocused();
  await page.getByRole("button", { name: "Yes, forget" }).click();
  await expect(page.getByText(`Its file .synapse/knowledge/${id}.json is still there.`)).toBeVisible();
  await expect(heading).toBeFocused();
});

test("an invalid file shows its name and reason", async ({ page, svc }) => {
  const name = `${"a".repeat(32)}.json`;
  mkdirSync(shop(svc, ".synapse", "knowledge"), { recursive: true });
  writeFileSync(shop(svc, ".synapse", "knowledge", name), "<<<<<<< HEAD\n{}\n");
  await signIn(page, svc);
  const checkout = await register(page, svc, "shop");
  await openView(page, svc, { c: checkout, review: "1" });

  await expect(page.getByText(name)).toBeVisible();
  await expect(page.getByText("is not valid JSON", { exact: false })).toBeVisible();
  await expect(page.getByRole("button", { name: "Knowledge · 1 to review" })).toBeVisible();
});

test("Escape closes the view and the focus goes back to its button", async ({ page, svc }) => {
  await signIn(page, svc);
  await register(page, svc, "shop");
  const button = page.getByRole("button", { name: /^Knowledge/ });
  await button.click();

  const heading = page.getByRole("heading", { name: "Knowledge" });
  await expect(heading).toBeFocused();
  await expect(button).toHaveAttribute("aria-pressed", "true");
  await page.keyboard.press("Escape");

  await expect(heading).toHaveCount(0);
  await expect(button).toBeFocused();
  await expect(button).toHaveAttribute("aria-pressed", "false");
});

test("one full path works with the keyboard only", async ({ page, svc }) => {
  await signIn(page, svc);
  const checkout = await register(page, svc, "shop");
  await openView(page, svc, { c: checkout, in: SHOP_FORM, at: SHOP_FORM_KEY });

  await page.getByRole("button", { name: "Add note" }).focus();
  await page.keyboard.press("Enter");
  await expect(page.getByLabel("Note", { exact: true })).toBeFocused();
  await page.keyboard.type(SAVED);
  await page.keyboard.press("Tab");
  await expect(page.getByRole("button", { name: "Save" })).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page.locator("aside.detail article")).toContainText(SAVED);
  await expect(page.getByRole("button", { name: "Add note" })).toBeFocused();

  await page.getByRole("button", { name: /^Knowledge/ }).focus();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("heading", { name: "Knowledge" })).toBeFocused();
  await page.getByRole("checkbox").focus();
  await page.keyboard.press("Space");
  await page.getByRole("button", { name: "Export" }).focus();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("button", { name: "Write files" })).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("status").filter({ hasText: "Written to" })).toHaveText("Written to .synapse/knowledge. Commit them yourself.");
});

test("a long text does not scroll the page sideways at 390 px", async ({ page, svc }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await signIn(page, svc);
  const checkout = await register(page, svc, "shop");
  await note(page, svc, `${"Retries".repeat(40)} are missing here`);
  await openView(page, svc, { c: checkout, review: "1" });
  await expect(page.getByRole("heading", { name: "Knowledge" })).toBeVisible();

  const widths = await page.evaluate(() => ({
    page: document.documentElement.scrollWidth,
    client: document.documentElement.clientWidth,
    view: document.querySelector("section[aria-labelledby='knowledge-title']")?.scrollWidth ?? 0,
    viewClient: document.querySelector("section[aria-labelledby='knowledge-title']")?.clientWidth ?? 0,
  }));
  expect(widths.page).toBeLessThanOrEqual(widths.client);
  expect(widths.view).toBeLessThanOrEqual(widths.viewClient);
});
