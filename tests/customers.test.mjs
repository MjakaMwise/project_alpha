// What customers do: find products, order with and without an account, pay, follow an order.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { fillDelivery, openShop, reachable, shot, sizes, sticksOut } from './shop.mjs';

let shop;
before(async () => {
  shop = await openShop({ CUSTOMIZE_WHATSAPP: '0700 000 000' });
  await shop.secondShop();
  await shop.boss('PUT', 'admin/shops/1/payment', { mpesa_kind: 'till', mpesa_number: '000001', mpesa_name: 'TEST TILL', on_delivery: true, delivery_fee: null });
});
after(() => shop?.close());

const text = async (page, selector) => (await page.locator(selector).first().innerText()).replace(/\s+/g, ' ');
const cart = (items) => ({ 'customize-cart': JSON.stringify(items) });
const placeOrder = (page) => page.getByRole('button', { name: /^Place order/ });

test('the first address shows every product, also those of new categories', async () => {
  const page = await shop.visit();
  const { products } = await shop.boss('GET', 'catalog');
  assert.equal(await page.locator('#shop-grid .shop-card').count(), products.length);
  await page.click('#shop-filters [data-category=Succulents]');
  assert.equal(await page.locator('#shop-grid .shop-card').count(), 1);
  assert.equal(await page.locator('#demo-note').isVisible(), false);
});

for (const size of Object.keys(sizes)) {
  test('a guest orders from two shops, pays, and finds the orders again: ' + size, async () => {
    const page = await shop.visit(size, cart({ calla: 2, test_palm: 1 }));
    await page.click('#nav-cart');
    await shot(page, size + '-cart');
    await page.click('.cart-checkout');
    await page.locator('.checkout-shop').nth(1).waitFor();
    await fillDelivery(page);
    await shot(page, size + '-checkout');

    // CASINI leaves the choice, so it has to be made. The second shop only takes M-Pesa.
    assert.equal(await page.locator('.pay-choice').count(), 1);
    await placeOrder(page).click();
    assert.match(await text(page, '.checkout-feedback'), /how you want to pay/);
    await page.getByLabel('When it is delivered').check();
    // 2 callas for 3,600, a palm for 5,400 and its delivery for 300.
    assert.match(await placeOrder(page).innerText(), /12,900/);
    await placeOrder(page).dblclick();
    await page.locator('#modal .order-number').nth(1).waitFor();
    await shot(page, size + '-placed');
    assert.equal(await page.locator('#modal .order-number').count(), 2);
    assert.equal(await page.locator('#cart-count').isVisible(), false);

    await page.getByRole('button', { name: 'Pay and follow this order' }).click();
    const how = await text(page, '.pay-steps');
    const number = (await page.locator('#modal-title').innerText()).replace('Order ', '');
    assert.match(how, /000002/);
    assert.match(how, new RegExp(number));
    assert.match(how, /5,700/);
    await shot(page, size + '-pay');
    await page.fill('#modal [name=code]', 'ABC');
    await page.getByRole('button', { name: 'Send the code' }).click();
    await page.getByText(/10 letters and digits from/).waitFor();
    await page.fill('#modal [name=code]', size === 'phone' ? 'testcode11' : 'testcode12');
    await page.getByRole('button', { name: 'Send the code' }).click();
    await page.getByText(/shop now checks/).waitFor();

    // After a reload the guest finds both orders in the account page.
    await page.reload();
    await page.click('#intro-skip');
    await page.click('#nav-user');
    await page.locator('.order-row').nth(1).waitFor();
    assert.equal(await page.locator('.order-row').count(), 2);
    assert.equal(await sticksOut(page), false);
    await shot(page, size + '-my-orders');
    await page.locator('.order-row', { hasText: number }).click();
    await page.getByRole('button', { name: 'Cancel order' }).click();
    await page.getByRole('button', { name: /Tap again/ }).click();
    await page.getByText('The shop owes you a refund').waitFor();
    await shot(page, size + '-cancelled');

    // Another device needs the number and the phone.
    const other = await shop.visit(size);
    await other.click('#nav-user');
    await other.click('#track-order');
    await other.getByLabel('Order number').fill(number);
    await other.getByLabel('Phone used at checkout').fill('0799 999 999');
    await other.getByRole('button', { name: 'Find my order' }).click();
    await other.getByText('No order matches').waitFor();
    await other.getByLabel('Phone used at checkout').fill('+254 712 345678');
    await other.getByRole('button', { name: 'Find my order' }).click();
    await other.locator('.order-timeline').waitFor();
    assert.equal(await other.getByRole('button', { name: 'Cancel order' }).count(), 0);
    assert.deepEqual([...page.scriptErrors, ...other.scriptErrors], []);
  });

  test('nothing covers the bar of Discover: ' + size, async () => {
    const page = await shop.visit(size);
    await page.click('#nav-discover');
    await shot(page, size + '-discover');
    const bar = await page.locator('.masthead').boundingBox();
    for (const selector of ['#discover-back', '.masthead .brand', '#nav-user']) {
      const box = await page.locator(selector).boundingBox();
      assert.ok(box.y >= bar.y && box.y + box.height <= bar.y + bar.height, selector + ' is inside the bar');
      assert.ok(await reachable(page.locator(selector)), selector + ' can be tapped');
    }
  });

  test('every angle of a space can be tapped after a plant is placed: ' + size, async () => {
    const page = await shop.visit(size);
    await page.click('#nav-rooms');
    await page.click('#record-room');
    await page.fill('#new-room-name', 'Test space');
    const picture = new URL('../assets/room.webp', import.meta.url).pathname;
    await page.locator('#modal input[type=file][multiple]').setInputFiles([picture, picture, picture]);
    await page.getByText('3 of 4 added').waitFor();
    await page.getByRole('button', { name: 'Save space' }).click();
    await page.click('#nav-shop');
    await page.locator('#shop-grid .try-in-room').first().click();
    await page.click('#change-space');
    await page.getByRole('button', { name: 'Test space' }).click();
    const stage = await page.locator('#stage').boundingBox();
    await page.mouse.click(stage.width / 2, stage.height / 2);
    await page.locator('#room-cart').waitFor();
    await shot(page, size + '-angles');
    for (const [index, thumb] of (await page.locator('.angle-thumb').all()).entries()) assert.ok(await reachable(thumb), 'angle ' + (index + 1));
    assert.ok(await reachable(page.locator('#room-cart-add')));
    assert.ok(await reachable(page.locator('#add-room-point')));
    await page.locator('.angle-thumb').nth(1).click();
    assert.match(await text(page, '#room-label'), /2\/3/);
  });
}

test('the page never sells more than there is', async () => {
  await shop.setProduct('orchid', { stock: 2, stock_was: null });
  await shop.setProduct('fern', { stock: 0, stock_was: null });
  const page = await shop.visit('phone');
  const card = (name) => page.locator('#shop-grid .shop-card', { hasText: name }).first();
  assert.match(await card('Boston Fern').innerText(), /Sold out/);
  await shot(page, 'phone-shop');
  await card('Boston Fern').click();
  assert.equal(await page.getByRole('button', { name: 'Sold out' }).isDisabled(), true);
  await page.getByRole('button', { name: 'Back to shop' }).click();
  await card('White Orchid').click();
  await shot(page, 'phone-product');
  for (let times = 0; times < 3; times += 1) await page.getByRole('button', { name: 'Add to cart', exact: true }).click();
  await page.getByText('Only 2 left of White Orchid, and they are in your cart.').waitFor();
  await page.click('#nav-cart');
  assert.equal(await page.getByRole('button', { name: 'Add one White Orchid' }).isDisabled(), true);

  // Someone else buys one while this cart is open.
  await shop.setProduct('orchid', { stock: 1, stock_was: 2, price: 4300 });
  await page.click('.cart-checkout');
  await page.getByText('Only 1 left of White Orchid.').waitFor();
  assert.equal(await placeOrder(page).isDisabled(), true);
  await shot(page, 'phone-problem');
  await page.getByRole('button', { name: 'Take 1' }).click();
  await page.getByRole('button', { name: /Place order.*4,300/ }).waitFor();

  // And the price changes while the checkout is open.
  await shop.setProduct('orchid', { stock: 1, stock_was: 1, price: 4400 });
  await fillDelivery(page);
  await page.getByLabel('When it is delivered').check();
  await placeOrder(page).click();
  await page.getByRole('button', { name: /Place order.*4,400/ }).waitFor();
  assert.match(await text(page, '.checkout-feedback'), /Prices have changed/);
  assert.equal(await page.inputValue('#modal [name=name]'), 'Test Guest');
  assert.equal(await page.getByLabel('When it is delivered').isChecked(), true);
  await placeOrder(page).click();
  await page.locator('#modal .order-number').waitFor();
  assert.deepEqual(page.scriptErrors, []);
});

test('an order whose answer got lost is not placed twice', async () => {
  const page = await shop.visit('computer', cart({ tulips: 1 }));
  await page.click('#nav-cart');
  await page.click('.cart-checkout');
  await fillDelivery(page);
  await page.getByLabel('When it is delivered').check();
  // The server gets the order, the answer never arrives.
  await page.route('**/api/activity', async (route) => { await route.fetch(); await route.abort(); }, { times: 1 });
  await placeOrder(page).click();
  await page.getByText('never placed twice').waitFor();
  await page.reload();
  await page.click('#intro-skip');
  await page.click('#nav-cart');
  await page.click('.cart-checkout');
  await page.getByLabel('When it is delivered').check();
  await placeOrder(page).click();
  await page.locator('#modal .order-number').waitFor();
  assert.equal(await page.evaluate(() => fetch('api/orders/mine').then((r) => r.json()).then((j) => j.orders.length)), 1);
});

test('a corrected address after a lost answer is never dropped silently', async () => {
  const page = await shop.visit('phone', cart({ tulips: 1 }));
  await page.click('#nav-cart');
  await page.click('.cart-checkout');
  await fillDelivery(page);
  await page.getByLabel('When it is delivered').check();
  await page.route('**/api/activity', async (route) => { await route.fetch(); await route.abort(); }, { times: 1 });
  await placeOrder(page).click();
  await page.getByText('never placed twice').waitFor();
  await page.fill('#modal [name=address]', 'Another street');
  await placeOrder(page).click();
  await page.getByText('You already ordered this cart').waitFor();
  const addresses = () => page.evaluate(() => fetch('api/orders/mine').then((r) => r.json()).then((j) => j.orders.map((order) => order.customer.address)));
  assert.deepEqual(await addresses(), ['Test Street, Nairobi']);
  await placeOrder(page).click();
  await page.locator('#modal .order-number').waitFor();
  assert.deepEqual(await addresses(), ['Another street', 'Test Street, Nairobi']);
});

test('skipping the walkthrough leaves the cart as it was', async () => {
  const page = await shop.visit('computer', cart({ tulips: 2 }));
  await page.evaluate(() => { startWalkthrough(); addToCart(productById('calla')); showPage('cart'); openCheckout(); });
  await page.locator('#modal[open]').waitFor();
  await page.click('.wt-skip');
  assert.equal(await page.evaluate(() => localStorage.getItem('customize-cart')), '{"tulips":2}');
  assert.equal(await page.locator('#modal[open]').count(), 0);
  assert.equal(await page.locator('.cart-line').count(), 1);
});

test('a product that is no longer sold leaves the cart and the total of a space', async () => {
  const { id } = await shop.boss('POST', 'admin/shops/1/products', { name: 'Short Visit', type: 'Plants', price: 900, height_cm: 30, image: 'assets/fern.webp' });
  const point = (product, x) => ({ x, y: 0.6, product: { id: product, name: product, price: 1, image: 'assets/fern.webp' } });
  const layout = JSON.stringify([['assets/room.webp:0', { points: [point(id, 0.3), point('calla', 0.6)] }]]);
  await shop.boss('DELETE', 'admin/products/' + id);
  const page = await shop.visit('computer', { ...cart({ [id]: 2, calla: 1 }), 'customize-room-layouts': layout });
  assert.equal(await text(page, '#cart-count'), '1');
  await page.click('#nav-rooms');
  await page.locator('#rooms-grid .shop-card').first().click();
  assert.match(await text(page, '#room-cart-info'), /1 item · KSh 3,600/);
  await page.locator('.room-point .point-product').first().click();
  assert.match(await text(page, '#item-sheet'), /No longer for sale/);
  assert.equal(await page.locator('#item-sheet').getByRole('button', { name: 'Add to cart' }).isDisabled(), true);
  assert.deepEqual(page.scriptErrors, []);
});

test('an account takes the guest\'s orders along and keeps a new name', async () => {
  const page = await shop.visit('phone', cart({ tulips: 1 }));
  await page.click('#nav-cart');
  await page.click('.cart-checkout');
  await fillDelivery(page);
  await page.getByLabel('When it is delivered').check();
  await placeOrder(page).click();
  await page.locator('#modal .order-number').waitFor();
  await page.goto(shop.url + '/auth.html?mode=signup');
  await page.fill('#signup-form [name=name]', 'Zawadi');
  await page.fill('#signup-form [name=email]', 'zawadi@example.test');
  await page.fill('#signup-form [name=password]', 'green-leaves');
  await page.click('#signup-form button[type=submit]');
  await page.click('#intro-skip');
  await page.click('#nav-user');
  await page.locator('.order-row').waitFor();
  await page.locator('#account-stats', { hasText: '1Order' }).waitFor();
  await page.click('#edit-account-name');
  await page.fill('#account-name-input', 'Zawadi M.');
  await page.getByRole('button', { name: 'Save name' }).click();
  await page.getByRole('heading', { name: 'Hello, Zawadi M.!' }).waitFor();
  await page.reload();
  await page.click('#intro-skip');
  await page.click('#nav-user');
  await page.getByRole('heading', { name: 'Hello, Zawadi M.!' }).waitFor();
  await shot(page, 'phone-account');

  // When the session ends elsewhere, this browser is a guest again.
  await page.context().clearCookies({ name: 'customize_session' });
  await page.reload();
  await page.click('#intro-skip');
  await page.click('#nav-user');
  await page.getByRole('link', { name: 'Create an account' }).waitFor();
  assert.equal(await page.locator('.order-row').count(), 0);
  assert.match(await page.locator('#account-contact a').getAttribute('href'), /wa\.me\/254700000000/);
  await shot(page, 'phone-guest');
});

test('a shop to try out says so and never promises a delivery', async () => {
  const demo = await openShop({ CUSTOMIZE_DEMO: '1' });
  try {
    const page = await demo.visit('phone', cart({ calla: 1 }));
    assert.equal(await page.locator('#demo-note').isVisible(), true);
    await page.click('#nav-cart');
    await page.click('.cart-checkout');
    await fillDelivery(page);
    await page.getByRole('button', { name: /^Place try-out order/ }).click();
    await page.locator('#modal .order-number').waitFor();
    await shot(page, 'phone-demo');
    assert.match(await text(page, '#modal'), /no shop receives the order/);
  } finally {
    await demo.close();
  }
});
