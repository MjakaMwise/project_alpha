// Starts the real server with new data on a free port, and opens browsers on it. No real shop,
// phone number or payment is involved.
import { spawn } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { chromium } from 'playwright';

const root = path.resolve(import.meta.dirname, '..');
const program = path.join(process.env.CARGO_TARGET_DIR || path.join(root, 'target'), 'debug/customize');
export const sizes = { computer: { width: 1280, height: 800 }, phone: { width: 390, height: 844 } };
export const admin = { email: 'admin@example.test', password: 'admin-password' };

const freePort = () => new Promise((resolve) => {
  const probe = createServer().listen(0, '127.0.0.1', () => {
    const { port } = probe.address();
    probe.close(() => resolve(port));
  });
});

/** A person with cookies of their own who talks to the server directly. */
export function person(url) {
  let cookies = {};
  return async (method, path, body) => {
    const response = await fetch(url + '/api/' + path, {
      method,
      headers: { 'Content-Type': 'application/json', Cookie: Object.entries(cookies).map((pair) => pair.join('=')).join('; ') },
      body: body && JSON.stringify(body),
    });
    for (const cookie of response.headers.getSetCookie()) {
      const [name, value] = cookie.split(';')[0].split('=');
      cookies = { ...cookies, [name]: value };
    }
    const answer = await response.json();
    if (!response.ok) throw new Error(method + ' ' + path + ': ' + answer.error);
    return answer;
  };
}

export async function openShop(settings = {}) {
  const data = mkdtempSync(path.join(tmpdir(), 'customize-pages-'));
  const port = await freePort();
  const url = 'http://127.0.0.1:' + port;
  // Settings of a real shop in this shell must not reach the tests.
  const ordinary = Object.fromEntries(Object.entries(process.env).filter(([name]) => !name.startsWith('CUSTOMIZE_')));
  const server = spawn(program, {
    cwd: data,
    env: { ...ordinary, CUSTOMIZE_DATA: data, PORT: port, CUSTOMIZE_ADMIN_EMAIL: admin.email, CUSTOMIZE_ADMIN_PASSWORD: admin.password, ...settings },
    stdio: ['ignore', 'ignore', 'inherit'],
  });
  for (let tries = 0; ; tries += 1) {
    if (await fetch(url).then(() => true, () => false)) break;
    if (tries > 100) throw new Error('The server did not start: ' + program);
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  const browser = await chromium.launch();
  const boss = person(url);
  await boss('POST', 'auth/login', admin);

  /** Changes some fields of a product. */
  const setProduct = async (id, change) => {
    const { shops } = await boss('GET', 'admin/shops');
    for (const shop of shops) {
      const { products } = await boss('GET', 'admin/shops/' + shop.id + '/products');
      const product = products.find((found) => found.id === id);
      if (product) return boss('PUT', 'admin/products/' + id, { ...product, ...change });
    }
    throw new Error('No product ' + id);
  };

  /** A second shop with its own owner, M-Pesa by paybill and a fixed delivery cost. */
  const secondShop = async () => {
    const owner = person(url);
    const login = { email: 'owner@example.test', password: 'owner-password' };
    const { user } = await owner('POST', 'auth/signup', { name: 'Test Owner', ...login });
    const shop = await boss('POST', 'admin/shops', { name: 'Second Shop', owner_id: user.id });
    await owner('PUT', 'admin/shops/' + shop.id + '/payment', { mpesa_kind: 'paybill', mpesa_number: '000002', mpesa_name: 'TEST PAYBILL', on_delivery: false, delivery_fee: 300 });
    const palm = await owner('POST', 'admin/shops/' + shop.id + '/products', { name: 'Test Palm', type: 'Succulents', price: 5400, height_cm: 120, stock: 3, image: 'assets/parlor_palm.webp' });
    return { owner, login, shop, palm };
  };

  /** A new browser, past the opening animation. Fails the test when a page has a script error. */
  const visit = async (size = 'computer', storage = {}) => {
    const context = await browser.newContext({ viewport: sizes[size], hasTouch: size === 'phone', isMobile: size === 'phone', reducedMotion: 'reduce', permissions: ['clipboard-write'] });
    const page = await context.newPage();
    page.setDefaultTimeout(10_000);
    page.scriptErrors = [];
    page.on('pageerror', (error) => page.scriptErrors.push(error.message));
    await page.addInitScript((values) => {
      for (const [key, value] of Object.entries(values)) if (localStorage.getItem(key) === null) localStorage.setItem(key, value);
    }, { 'customize-intro-seen': '1', 'customize-room-chosen': '1', ...storage });
    await page.goto(url);
    await page.click('#intro-skip');
    await page.locator('#shop-grid .shop-card').first().waitFor();
    return page;
  };

  const logIn = async (page, { email, password }, next = '') => {
    await page.goto(url + '/auth.html' + next);
    await page.fill('#login-form [name=email]', email);
    await page.fill('#login-form [name=password]', password);
    await page.click('#login-form button[type=submit]');
    await page.waitForURL((address) => !address.pathname.includes('auth'));
  };

  const close = async () => {
    await browser.close();
    server.kill();
    rmSync(data, { recursive: true, force: true });
  };
  return { url, boss, setProduct, secondShop, visit, logIn, close };
}

/** Fills in the delivery details of the open checkout. */
export async function fillDelivery(page) {
  await page.fill('#modal [name=name]', 'Test Guest');
  await page.fill('#modal [name=phone]', '0712 345 678');
  await page.fill('#modal [name=address]', 'Test Street, Nairobi');
}

/** Whether a tap in the middle of this element reaches it, and nothing sticks out sideways. */
export const reachable = (locator) => locator.evaluate((node) => {
  const box = node.getBoundingClientRect();
  const hit = document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2);
  return Boolean(hit) && (node === hit || node.contains(hit) || hit.contains(node));
});
export const sticksOut = (page) => page.evaluate(() => document.documentElement.scrollWidth - innerWidth > 1);

/** With SHOTS=<folder> the tests also leave pictures of what they saw. */
export async function shot(page, name) {
  if (process.env.SHOTS) await page.screenshot({ path: path.join(process.env.SHOTS, name + '.png') });
}
