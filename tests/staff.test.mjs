// What the people behind the shop do: shop owners with their own shop, admins with everything.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { admin, openShop, person, shot, sizes, sticksOut } from './shop.mjs';

let shop, second, customer;
before(async () => {
  shop = await openShop();
  second = await shop.secondShop();
  customer = person(shop.url);
});
after(() => shop?.close());

const delivery = { name: 'Test Customer', phone: '0712 345 678', address: 'Test Street, Nairobi', note: '' };
let count = 0;
/** One order at each named shop: 'calla' at CASINI, 'test_palm' at the second shop. */
const order = async (product, code) => {
  const { placed: [placed] } = await customer('POST', 'activity', { kind: 'cart_order', order_id: 'staff-order-' + (count += 1), items: [{ product_id: product, quantity: 1 }], delivery });
  return code ? customer('POST', 'orders/' + placed.number + '/payment', { code }) : placed;
};
const confirm = async (page, name) => {
  await page.locator('#order-form').getByRole('button', { name, exact: true }).click();
  await page.locator('#confirm-yes').click();
};
/** Every button of the open list lies inside the window. */
const allInside = (page, rows) => page.locator(rows + ' button, ' + rows + ' select').evaluateAll((nodes) => nodes.every((node) => {
  const box = node.getBoundingClientRect();
  return !box.width || (box.left >= 0 && box.right <= innerWidth);
}));

for (const [index, size] of Object.keys(sizes).entries()) {
  test('a shop owner adds a product, changes stock and payment: ' + size, async () => {
    const page = await shop.visit(size);
    await shop.logIn(page, second.login, '?next=admin');
    // Only their own shop, open at once, without what only admins may do.
    await page.locator('#product-rows tr', { hasText: 'Test Palm' }).waitFor();
    assert.equal(await page.locator('#shop-rows tr').count(), 1);
    for (const hidden of ['#tab-users', '#new-shop']) assert.equal(await page.locator(hidden).isVisible(), false, hidden);
    assert.equal(await page.locator('#shop-rows').getByRole('button', { name: /Edit|Suspend|Delete/ }).count(), 0);
    assert.ok(await allInside(page, '#product-rows') && await allInside(page, '#shop-rows') && !(await sticksOut(page)));
    await shot(page, size + '-owner');

    const name = 'New Plant ' + index;
    await page.click('#new-product');
    const form = page.locator('#product-form');
    await form.getByLabel('Name', { exact: true }).fill(name);
    await form.getByLabel('Category').fill('Plants');
    await form.getByLabel('Price (KSh)').fill('1500');
    await form.getByLabel('Height (cm)').fill('45');
    await form.getByLabel('In stock').fill('4');
    await form.getByRole('button', { name: 'Save product' }).click();
    await form.getByText('Add a picture of the product.').waitFor();
    await form.locator('[name=file]').setInputFiles(new URL('../assets/fern.webp', import.meta.url).pathname);
    await page.locator('#product-preview').waitFor();
    await shot(page, size + '-product-form');
    await form.getByRole('button', { name: 'Save product' }).click();
    const row = page.locator('#product-rows tr', { hasText: name });
    await row.getByText('4 in stock').waitFor();
    const found = (await customer('GET', 'catalog')).products.find((product) => product.name === name);
    assert.equal(found.stock, 4);
    assert.match(found.image, /^uploads\//);

    // A piece is sold while the form is open: the number is asked for again, not overwritten.
    await row.getByRole('button', { name: 'Edit' }).click();
    await order(found.id);
    await form.getByLabel('In stock').fill('10');
    await form.getByRole('button', { name: 'Save product' }).click();
    await form.getByText('changed while this form was open').waitFor();
    assert.equal(await form.getByLabel('In stock').inputValue(), '3');
    await form.getByLabel('In stock').fill('9');
    await form.getByRole('button', { name: 'Save product' }).click();
    await row.getByText('9 in stock').waitFor();

    await page.locator('#shop-rows').getByRole('button', { name: 'Payment' }).click();
    const payment = page.locator('#payment-form');
    assert.equal(await payment.getByLabel('Till or paybill number').inputValue(), '000002');
    await payment.locator('[name=mpesa_kind]').selectOption('');
    await payment.getByRole('button', { name: 'Save' }).click();
    await payment.getByText('Choose at least one way to pay').waitFor();
    await payment.locator('[name=mpesa_kind]').selectOption('paybill');
    await payment.getByLabel('Delivery cost').fill(String(300 + index));
    await shot(page, size + '-payment-form');
    await payment.getByRole('button', { name: 'Save' }).click();
    await page.locator('#shop-rows').getByText('Delivery KSh ' + (300 + index)).waitFor();
    assert.deepEqual(page.scriptErrors, []);
  });

  test('a shop owner checks a payment, delivers, and refunds: ' + size, async () => {
    const other = await order('calla');
    const mine = await order('test_palm', 'TESTCODE2' + index);
    const page = await shop.visit(size);
    await shop.logIn(page, second.login, '?next=admin');
    await page.click('#tab-orders');
    const row = page.locator('#order-rows tr', { hasText: mine.number });
    await row.waitFor();
    assert.equal(await page.locator('#order-rows tr', { hasText: other.number }).count(), 0);
    assert.equal(await sticksOut(page), false);
    await shot(page, size + '-owner-orders');
    await page.getByRole('button', { name: /Payments to check/ }).click();
    await row.click();
    await shot(page, size + '-order');
    await page.fill('#order-note', 'No money with this code');
    await confirm(page, 'Payment not found');
    await page.locator('.payment-box .pay.unpaid').first().waitFor();
    assert.equal((await customer('GET', 'orders/mine')).orders.find((found) => found.id === mine.id).payment.events.at(-1).note, 'No money with this code');

    // Enter keeps the order open, and a refused code can be corrected.
    const taken = await order('test_palm', 'TESTCODE4' + index);
    await page.fill('#order-note', 'Seen on the statement');
    await page.fill('#payment-code', taken.payment.code);
    await page.press('#payment-code', 'Enter');
    await confirm(page, 'Mark as paid');
    await page.getByText('already belongs to another order').waitFor();
    assert.deepEqual([await page.inputValue('#payment-code'), await page.inputValue('#order-note')], [taken.payment.code, 'Seen on the statement']);

    await page.fill('#payment-code', 'TESTCODE3' + index);
    await confirm(page, 'Mark as paid');
    await page.locator('.payment-box .pay.paid').first().waitFor();
    await confirm(page, 'Mark as confirmed');
    await page.locator('#order-detail .status.confirmed').first().waitFor();

    // The admin cancels it meanwhile. The owner's next step is refused and shows the order as it is.
    await shop.boss('PUT', 'admin/orders/' + mine.id, { status: 'cancelled' });
    await confirm(page, 'Mark as preparing');
    await page.locator('#order-form .message').waitFor();
    await confirm(page, 'Refund sent');
    await page.locator('.payment-box .pay.refunded').first().waitFor();
    const seen = (await customer('GET', 'orders/mine')).orders.find((found) => found.id === mine.id);
    assert.deepEqual([seen.status, seen.payment.status, seen.payment.code], ['cancelled', 'refunded', 'TESTCODE3' + index]);
    assert.deepEqual(page.scriptErrors, []);
  });

  test('an admin makes a shop with an owner and a link for a new password: ' + size, async () => {
    const friend = { email: 'friend' + index + '@example.test', password: 'friend-password' };
    await person(shop.url)('POST', 'auth/signup', { name: 'Test Friend ' + index, ...friend });
    const page = await shop.visit(size);
    await shop.logIn(page, admin, '?next=admin');
    await page.locator('#shop-rows tr').nth(1).waitFor();
    assert.ok(await allInside(page, '#shop-rows') && !(await sticksOut(page)));
    await shot(page, size + '-admin-shops');
    await page.click('#new-shop');
    await page.getByLabel('Name', { exact: true }).first().fill('Third Shop ' + index);
    await page.locator('#shop-form [name=owner_id]').selectOption({ label: 'Test Friend ' + index + ' · ' + friend.email });
    await page.getByRole('button', { name: 'Save shop' }).click();
    await page.locator('#shop-rows tr', { hasText: 'Third Shop ' + index }).waitFor();

    await page.click('#tab-users');
    const row = page.locator('#user-rows tr', { hasText: friend.email });
    await row.waitFor();
    assert.equal(await row.getByRole('combobox').inputValue(), 'shop_owner');
    assert.ok(await allInside(page, '#user-rows') && !(await sticksOut(page)));
    await shot(page, size + '-admin-users');
    await row.getByRole('button', { name: 'New password' }).click();
    await page.locator('#link-dialog[open]').waitFor();
    const link = await page.inputValue('#link-address');

    const other = await shop.visit(size);
    await other.goto(link);
    await other.getByText(friend.email).waitFor();
    await other.fill('#reset-form [name=password]', 'a-new-password');
    await other.getByRole('button', { name: 'Save and log in' }).click();
    await other.waitForURL(shop.url + '/');
    await shop.logIn(other, { ...friend, password: 'a-new-password' }, '?next=admin');
    await other.locator('#shop-rows', { hasText: 'Third Shop ' + index }).waitFor();
    assert.deepEqual([...page.scriptErrors, ...other.scriptErrors], []);
  });
}

test('a shopper and a visitor see no admin page', async () => {
  const page = await shop.visit();
  await page.goto(shop.url + '/admin');
  await page.getByText('Log in with the account of a shop owner or an admin.').waitFor();
  await person(shop.url)('POST', 'auth/signup', { name: 'Test Shopper', email: 'shopper@example.test', password: 'shopper-password' });
  await shop.logIn(page, { email: 'shopper@example.test', password: 'shopper-password' }, '?next=admin');
  await page.getByText('This account has no shop to manage.').waitFor();
  assert.equal(await page.locator('#console').isVisible(), false);
});

test('a late answer never replaces the orders of the chosen filter', async () => {
  await order('calla');
  const page = await shop.visit();
  await shop.logIn(page, admin, '?next=admin');
  await page.click('#tab-orders');
  await page.locator('#order-rows .status').first().waitFor();
  await page.route('**/api/admin/orders?*status=placed*', async (route) => {
    await new Promise((resolve) => setTimeout(resolve, 600));
    await route.continue();
  });
  const late = page.waitForResponse(/status=placed/);
  await page.selectOption('#order-status', 'placed');
  await page.selectOption('#order-status', 'preparing');
  await late;
  await page.waitForTimeout(200);
  assert.equal(await page.locator('#order-rows .status.placed').count(), 0);
});

test('older orders come with a button when the list is long', async () => {
  for (let round = 0; round < 101; round += 1) await person(shop.url)('POST', 'activity', { kind: 'cart_order', order_id: 'long-list-order-' + round, items: [{ product_id: 'tulips', quantity: 1 }], delivery });
  const page = await shop.visit();
  await shop.logIn(page, admin, '?next=admin');
  await page.click('#tab-orders');
  await page.locator('#order-rows tr').nth(99).waitFor();
  await page.click('#order-more');
  await page.locator('#order-rows tr').nth(100).waitFor();
});
