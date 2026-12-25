'use strict';
// The pages behind the shop: shops, products, payment, orders, users. Admins see everything. Shop
// owners see their own shops; the server refuses the rest, so it is not shown to them.
(function () {
  const $ = (id) => document.getElementById(id);
  const money = (amount) => 'KSh ' + new Intl.NumberFormat('en-KE').format(amount);
  const date = (seconds) => new Date(seconds * 1000).toLocaleDateString(undefined, { year: 'numeric', month: 'short', day: 'numeric' });
  const roleNames = { shopper: 'Shopper', shop_owner: 'Shop owner', admin: 'Admin' };
  let me = null;
  const isAdmin = () => me?.role === 'admin';
  let shops = [];
  let users = [];
  let selectedShop = null;
  let editingShop = null;
  let editingProduct = null;
  let toastTimer;

  async function api(path, options = {}) {
    const init = { ...options, headers: { ...(options.headers || {}) } };
    if (options.json !== undefined) {
      init.body = JSON.stringify(options.json);
      init.headers['Content-Type'] = 'application/json';
    }
    const response = await fetch('api/' + path, init).catch(() => {
      throw new Error('Could not reach the shop. Check your connection and try again.');
    });
    const body = await response.json().catch(() => ({}));
    if (response.status === 401) showGate('login');
    if (!response.ok) throw Object.assign(new Error(body.error || 'Something went wrong. Try again.'), { stock: body.stock, status: response.status });
    return body;
  }

  function el(tag, props = {}, ...children) {
    const node = document.createElement(tag);
    for (const [key, value] of Object.entries(props)) {
      if (key === 'class') node.className = value;
      else if (key === 'text') node.textContent = value;
      else if (key.startsWith('on')) node.addEventListener(key.slice(2), value);
      else node.setAttribute(key, value);
    }
    node.append(...children.filter((child) => child !== null && child !== undefined));
    return node;
  }

  function toast(text) {
    const box = $('toast');
    box.textContent = text;
    box.hidden = false;
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => { box.hidden = true; }, 2600);
  }

  function formError(form, text) {
    const box = form.querySelector('.message');
    box.textContent = text;
    box.hidden = !text;
  }

  function confirmAction(title, text, yes = 'Delete') {
    return new Promise((resolve) => {
      const dialog = $('confirm-dialog');
      $('confirm-title').textContent = title;
      $('confirm-text').textContent = text;
      $('confirm-yes').textContent = yes;
      dialog.returnValue = '';
      dialog.addEventListener('close', () => resolve(dialog.returnValue === 'yes'), { once: true });
      dialog.showModal();
    });
  }

  function showGate(kind) {
    $('console').hidden = true;
    $('gate').hidden = false;
    $('logout').hidden = kind === 'login' || kind === 'offline';
    const link = $('gate-link');
    for (const dialog of document.querySelectorAll('dialog[open]')) dialog.close();
    if (kind === 'login') {
      $('gate-title').textContent = 'For shop owners and admins';
      $('gate-text').textContent = 'Log in with the account of a shop owner or an admin.';
      link.textContent = 'Log in';
      link.href = 'auth.html?next=admin';
    } else if (kind === 'forbidden') {
      $('gate-title').textContent = 'For shop owners and admins';
      $('gate-text').textContent = 'You are signed in as ' + me.email + '. This account has no shop to manage.';
      link.textContent = 'Back to the shop';
      link.href = './';
    } else {
      $('gate-title').textContent = 'The shop does not answer';
      $('gate-text').textContent = 'Check your connection and try again.';
      link.textContent = 'Reload';
      link.href = 'admin.html';
    }
  }

  /* ---------- shops ---------- */

  // How customers pay this shop, in one line.
  function paymentText(shop) {
    const { mpesa, on_delivery: onDelivery } = shop.payment;
    return [mpesa && 'M-Pesa ' + mpesa.kind + ' ' + mpesa.number, onDelivery && 'Pay on delivery',
      shop.delivery_fee === null ? null : shop.delivery_fee ? 'Delivery ' + money(shop.delivery_fee) : 'Free delivery'].filter(Boolean).join(' · ');
  }

  function renderShops() {
    const rows = $('shop-rows');
    if (!shops.length) {
      rows.replaceChildren(el('tr', {}, el('td', { colspan: 6, class: 'empty', text: $('shop-search').value ? 'No shops match.' : isAdmin() ? 'No shops yet. Create one.' : 'You have no shop yet. An admin makes you the owner of one.' })));
      return;
    }
    rows.replaceChildren(...shops.map((shop) => {
      const suspended = shop.status === 'suspended';
      return el('tr', { 'aria-selected': String(selectedShop?.id === shop.id) },
        el('td', {}, el('strong', { text: shop.name }), el('span', { class: 'sub', text: paymentText(shop) })),
        el('td', { class: 'hide-narrow' }, shop.owner ? el('span', { text: shop.owner.name }) : el('span', { class: 'sub', text: 'No owner' }), shop.owner ? el('span', { class: 'sub', text: shop.owner.email }) : null),
        el('td', { class: 'hide-narrow', text: String(shop.product_count) }),
        el('td', {}, el('span', { class: 'badge ' + shop.status, text: suspended ? 'Suspended' : 'Active' })),
        el('td', { class: 'hide-narrow', text: date(shop.created_at) }),
        el('td', { class: 'actions' },
          el('button', { class: 'small', type: 'button', text: 'Products', onclick: () => selectShop(shop) }),
          el('button', { class: 'small', type: 'button', text: 'Payment', onclick: () => openPayment(shop) }),
          ...(isAdmin() ? [
            el('button', { class: 'small', type: 'button', text: 'Edit', onclick: () => openShop(shop) }),
            el('button', { class: 'small', type: 'button', text: suspended ? 'Activate' : 'Suspend', onclick: () => toggleShop(shop) }),
            el('button', { class: 'small danger', type: 'button', text: 'Delete', onclick: () => deleteShop(shop) }),
          ] : []),
        ),
      );
    }));
  }

  async function loadShops() {
    const q = $('shop-search').value.trim();
    shops = (await api('admin/shops' + (q ? '?q=' + encodeURIComponent(q) : ''))).shops;
    if (selectedShop) selectedShop = shops.find((shop) => shop.id === selectedShop.id) || selectedShop;
    renderShops();
  }

  function shopBody(form) {
    const data = Object.fromEntries(new FormData(form));
    return {
      name: data.name,
      // The server makes the short name of a new shop.
      slug: editingShop?.slug,
      description: data.description,
      owner_id: data.owner_id ? Number(data.owner_id) : null,
      status: data.status,
    };
  }

  async function openShop(shop) {
    editingShop = shop || null;
    const form = $('shop-form');
    form.reset();
    formError(form, '');
    $('shop-dialog-title').textContent = shop ? 'Edit ' + shop.name : 'New shop';
    try { users = (await api('admin/users')).users; } catch {}
    const select = form.elements.owner_id;
    select.replaceChildren(el('option', { value: '', text: 'No owner' }), ...users.map((user) => el('option', { value: String(user.id), text: user.name + ' · ' + user.email })));
    if (shop) {
      form.elements.name.value = shop.name;
      form.elements.description.value = shop.description;
      select.value = shop.owner ? String(shop.owner.id) : '';
      form.elements.status.value = shop.status;
    }
    $('shop-dialog').showModal();
    form.elements.name.focus();
  }

  $('shop-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    const form = event.target;
    if (!form.elements.name.value.trim()) return formError(form, 'Give the shop a name.');
    const send = form.querySelector('[type="submit"]');
    send.disabled = true;
    try {
      const saved = editingShop
        ? await api('admin/shops/' + editingShop.id, { method: 'PUT', json: shopBody(form) })
        : await api('admin/shops', { method: 'POST', json: shopBody(form) });
      $('shop-dialog').close();
      toast(editingShop ? 'Shop saved.' : saved.name + ' created.');
      await loadShops();
      if (!editingShop) selectShop(shops.find((shop) => shop.id === saved.id) || saved);
    } catch (error) {
      formError(form, error.message);
    } finally {
      send.disabled = false;
    }
  });

  async function toggleShop(shop) {
    const suspend = shop.status !== 'suspended';
    if (suspend && !(await confirmAction('Suspend ' + shop.name + '?', 'Its products disappear from the shop until you activate it again.', 'Suspend'))) return;
    try {
      await api('admin/shops/' + shop.id, { method: 'PUT', json: { name: shop.name, slug: shop.slug, description: shop.description, owner_id: shop.owner?.id ?? null, status: suspend ? 'suspended' : 'active' } });
      toast(shop.name + (suspend ? ' suspended.' : ' is active again.'));
      await loadShops();
    } catch (error) { toast(error.message); }
  }

  async function deleteShop(shop) {
    const products = shop.product_count === 1 ? '1 product' : shop.product_count + ' products';
    if (!(await confirmAction('Delete ' + shop.name + '?', 'This permanently deletes the shop and its ' + products + '. It cannot be undone.'))) return;
    try {
      await api('admin/shops/' + shop.id, { method: 'DELETE' });
      if (selectedShop?.id === shop.id) { selectedShop = null; $('products-panel').hidden = true; }
      toast(shop.name + ' deleted.');
      await loadShops();
    } catch (error) { toast(error.message); }
  }

  /* ---------- payment and delivery of a shop ---------- */

  const paymentForm = $('payment-form');
  let payingShop = null;
  function showPaymentFields() {
    const kind = paymentForm.elements.mpesa_kind.value;
    for (const field of paymentForm.querySelectorAll('[data-mpesa]')) field.hidden = !kind;
    for (const field of paymentForm.querySelectorAll('[data-paybill]')) field.hidden = kind !== 'paybill';
  }
  paymentForm.elements.mpesa_kind.addEventListener('change', showPaymentFields);

  function openPayment(shop) {
    payingShop = shop;
    const f = paymentForm.elements;
    const { mpesa, on_delivery: onDelivery } = shop.payment;
    formError(paymentForm, '');
    $('payment-dialog-title').textContent = 'Payment and delivery · ' + shop.name;
    f.mpesa_kind.value = mpesa?.kind || '';
    f.mpesa_number.value = mpesa?.number || '';
    f.mpesa_account.value = mpesa?.account || '';
    f.mpesa_name.value = mpesa?.name || '';
    f.on_delivery.checked = onDelivery;
    f.delivery_fee.value = shop.delivery_fee ?? '';
    showPaymentFields();
    $('payment-dialog').showModal();
  }

  paymentForm.addEventListener('submit', async (event) => {
    event.preventDefault();
    const f = paymentForm.elements;
    if (!f.delivery_fee.validity.valid) return formError(paymentForm, 'Enter the delivery cost in whole shillings, or leave it empty.');
    const send = paymentForm.querySelector('[type="submit"]');
    send.disabled = true;
    try {
      await api('admin/shops/' + payingShop.id + '/payment', { method: 'PUT', json: {
        mpesa_kind: f.mpesa_kind.value, mpesa_number: f.mpesa_number.value, mpesa_account: f.mpesa_account.value, mpesa_name: f.mpesa_name.value,
        on_delivery: f.on_delivery.checked, delivery_fee: f.delivery_fee.value === '' ? null : Number(f.delivery_fee.value),
      } });
      $('payment-dialog').close();
      toast('Payment and delivery saved.');
      await loadShops();
    } catch (error) {
      formError(paymentForm, error.message);
    } finally {
      send.disabled = false;
    }
  });

  /* ---------- products ---------- */

  async function selectShop(shop, scroll = true) {
    selectedShop = shop;
    renderShops();
    $('products-panel').hidden = false;
    $('products-title').textContent = 'Products · ' + shop.name;
    await loadProducts();
    if (scroll) $('products-panel').scrollIntoView({ behavior: matchMedia('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth', block: 'start' });
  }

  let products = [];
  async function loadProducts() {
    try {
      products = (await api('admin/shops/' + selectedShop.id + '/products')).products;
    } catch (error) { toast(error.message); products = []; }
    const rows = $('product-rows');
    if (!products.length) {
      rows.replaceChildren(el('tr', {}, el('td', { colspan: 6, class: 'empty', text: 'No products in this shop yet.' })));
      return;
    }
    rows.replaceChildren(...products.map((product) => el('tr', {},
      el('td', {}, el('img', { class: 'thumb', alt: '', src: product.image || 'assets/' + product.id + '.webp', loading: 'lazy' })),
      el('td', {}, el('strong', { text: product.name }), el('span', { class: 'sub', text: product.height_cm + ' cm' })),
      el('td', { class: 'hide-narrow', text: product.type }),
      el('td', { text: money(product.price) }),
      el('td', {}, el('span', { class: product.stock === 0 ? 'danger' : product.stock === undefined ? 'sub' : '', text: product.stock === undefined ? 'Not counted' : product.stock ? product.stock + ' in stock' : 'Sold out' })),
      el('td', { class: 'actions' },
        el('button', { class: 'small', type: 'button', text: 'Edit', onclick: () => openProduct(product) }),
        el('button', { class: 'small danger', type: 'button', text: 'Remove', onclick: () => removeProduct(product) }),
      ),
    )));
  }

  // The picture as customers will see it: the chosen file, the address, or the one it has now.
  let previewFile;
  function showPreview() {
    const f = $('product-form').elements;
    const box = $('product-preview');
    if (previewFile) URL.revokeObjectURL(previewFile);
    previewFile = f.file.files[0] && URL.createObjectURL(f.file.files[0]);
    const source = previewFile || f.image.value.trim() || (editingProduct && !editingProduct.image ? 'assets/' + editingProduct.id + '.webp' : '');
    box.hidden = !source;
    if (source) box.src = source; else box.removeAttribute('src');
  }
  for (const field of ['file', 'image']) $('product-form').elements[field].addEventListener('change', showPreview);
  $('product-preview').addEventListener('error', () => { $('product-preview').hidden = true; });

  function openProduct(product) {
    editingProduct = product || null;
    const form = $('product-form');
    form.reset();
    formError(form, '');
    $('product-dialog-title').textContent = product ? 'Edit ' + product.name : 'Add product to ' + selectedShop.name;
    if (product) {
      for (const name of ['name', 'type', 'price', 'height_cm', 'stock', 'vessel', 'size', 'light', 'scale', 'description']) form.elements[name].value = product[name] ?? '';
      form.elements.tags.value = product.tags.join(', ');
      form.elements.image.value = product.image || '';
    }
    showPreview();
    $('product-dialog').showModal();
    form.elements.name.focus();
  }

  $('product-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    const form = event.target;
    const f = form.elements;
    if (!f.name.value.trim() || !f.type.value.trim() || !f.price.value || !f.height_cm.value) return formError(form, 'Name, category, price and height are required.');
    if ([f.price, f.height_cm, f.stock].some((field) => !field.validity.valid)) return formError(form, 'Price, height and stock are whole numbers: a price from 1 KSh, a height from 5 to 300 cm.');
    if (!f.file.files[0] && !f.image.value.trim() && (!editingProduct || editingProduct.image)) return formError(form, 'Add a picture of the product.');
    const send = form.querySelector('[type="submit"]');
    send.disabled = true;
    try {
      const file = f.file.files[0];
      if (file) {
        if (file.size > 5 * 1024 * 1024) throw new Error('That image is larger than 5 MB.');
        const uploaded = await api('admin/uploads', { method: 'POST', body: file, headers: { 'Content-Type': file.type || 'application/octet-stream' } });
        f.image.value = uploaded.url;
        f.file.value = '';
        showPreview();
      }
      const body = {
        name: f.name.value, type: f.type.value, vessel: f.vessel.value, description: f.description.value,
        price: Number(f.price.value), height_cm: Number(f.height_cm.value), size: f.size.value, light: f.light.value,
        scale: f.scale.value ? Number(f.scale.value) : null,
        tags: f.tags.value.split(',').map((tag) => tag.trim()).filter(Boolean),
        image: f.image.value || null,
        stock: f.stock.value === '' ? null : Number(f.stock.value),
      };
      // Pieces sold while this form was open are not overwritten.
      if (editingProduct) body.stock_was = editingProduct.stock ?? null;
      if (editingProduct) await api('admin/products/' + encodeURIComponent(editingProduct.id), { method: 'PUT', json: body });
      else await api('admin/shops/' + selectedShop.id + '/products', { method: 'POST', json: body });
      $('product-dialog').close();
      toast(editingProduct ? 'Product saved.' : body.name + ' added.');
      await Promise.all([loadProducts(), loadShops()]);
    } catch (error) {
      if (editingProduct && error.stock !== undefined) {
        editingProduct = { ...editingProduct, stock: error.stock ?? undefined };
        f.stock.value = error.stock ?? '';
      }
      formError(form, error.message);
    } finally {
      send.disabled = false;
    }
  });

  async function removeProduct(product) {
    if (!(await confirmAction('Remove ' + product.name + '?', 'It is permanently removed from ' + selectedShop.name + ' and the shop. It cannot be undone.', 'Remove'))) return;
    try {
      await api('admin/products/' + encodeURIComponent(product.id), { method: 'DELETE' });
      toast(product.name + ' removed.');
      await Promise.all([loadProducts(), loadShops()]);
    } catch (error) { toast(error.message); }
  }

  /* ---------- users ---------- */

  async function loadUsers() {
    const q = $('user-search').value.trim();
    try { users = (await api('admin/users' + (q ? '?q=' + encodeURIComponent(q) : ''))).users; } catch (error) { return toast(error.message); }
    const rows = $('user-rows');
    if (!users.length) {
      rows.replaceChildren(el('tr', {}, el('td', { colspan: 5, class: 'empty', text: 'No users match.' })));
      return;
    }
    rows.replaceChildren(...users.map((user) => {
      const select = el('select', { 'aria-label': 'Role for ' + user.email });
      for (const [value, label] of Object.entries(roleNames)) select.append(el('option', { value, text: label }));
      select.value = user.role;
      select.addEventListener('change', async () => {
        try {
          await api('admin/users/' + user.id, { method: 'PUT', json: { role: select.value } });
          user.role = select.value;
          toast(user.name + ' is now ' + roleNames[select.value].toLowerCase() + '.');
        } catch (error) {
          select.value = user.role;
          toast(error.message);
        }
      });
      return el('tr', {},
        el('td', {}, el('strong', { text: user.name }), user.id === me.id ? el('span', { class: 'sub', text: 'You' }) : null),
        el('td', { text: user.email }),
        el('td', {}, select),
        el('td', { class: 'hide-narrow', text: date(user.created_at) }),
        el('td', {}, el('button', { class: 'small', type: 'button', text: 'New password', onclick: () => makeLink(user) })),
      );
    }));
  }

  // There is no mail service: the admin sends the link to the person, for example by WhatsApp.
  async function makeLink(user) {
    try {
      const { path } = await api('admin/users/' + user.id + '/reset-link', { method: 'POST' });
      $('link-text').textContent = 'Send this link to ' + user.name + ' (' + user.email + '). It works once, within 24 hours. ' +
        'Make sure you know who is asking: whoever opens it gets into this account.';
      $('link-address').value = new URL('.' + path, location.href).href;
      $('link-copy').textContent = 'Copy link';
      $('link-dialog').showModal();
    } catch (error) {
      toast(error.message);
    }
  }
  $('link-copy').addEventListener('click', async () => {
    let copied = true;
    $('link-address').select();
    try { await navigator.clipboard.writeText($('link-address').value); } catch { copied = document.execCommand('copy'); }
    $('link-copy').textContent = copied ? 'Copied' : 'Copy the link by hand';
  });

  /* ---------- orders ---------- */

  const statusNames = { placed: 'Placed', confirmed: 'Confirmed', preparing: 'Preparing', out_for_delivery: 'Out for delivery', delivered: 'Delivered', cancelled: 'Cancelled' };
  const stamp = (seconds) => new Date(seconds * 1000).toLocaleString(undefined, { day: 'numeric', month: 'short', year: 'numeric', hour: '2-digit', minute: '2-digit' });
  const dayStart = (value, plusDays = 0) => {
    if (!value) return '';
    const [y, m, d] = value.split('-').map(Number);
    return String(Math.floor(new Date(y, m - 1, d + plusDays).getTime() / 1000));
  };
  const paymentNames = { unpaid: 'Not paid', submitted: 'Code to check', paid: 'Paid', refund_due: 'Refund due', refunded: 'Refunded' };
  const methodNames = { mpesa: 'M-Pesa', on_delivery: 'On delivery' };
  let current = null;
  let listed = [];
  let asked = 0;

  async function loadOrders({ older = false, quiet = false } = {}) {
    const params = new URLSearchParams();
    const q = $('order-search').value.trim();
    if (q) params.set('q', q);
    if ($('order-status').value) params.set('status', $('order-status').value);
    if ($('order-payment').value) params.set('payment', $('order-payment').value);
    if ($('order-shop').value) params.set('shop', $('order-shop').value);
    if ($('order-from').value) params.set('from', dayStart($('order-from').value));
    if ($('order-to').value) params.set('to', dayStart($('order-to').value, 1));
    if (older) params.set('before', listed.at(-1).id);
    params.set('today', dayStart(new Date().toLocaleDateString('en-CA')));
    // On a slow line an earlier answer may come last. Only the newest question counts.
    const turn = asked += 1;
    let data;
    try { data = await api('admin/orders?' + params); } catch (error) { return quiet || turn !== asked ? undefined : toast(error.message); }
    if (turn !== asked) return;
    listed = older ? [...listed, ...data.orders] : data.orders;
    $('order-more').hidden = !data.more;
    const c = data.counts;
    document.title = (c.new ? '(' + c.new + ') ' : '') + 'Shop admin · Customize';
    const count = (value, label, status, payment = '') => el('button', { type: 'button', onclick: () => { $('order-status').value = status; $('order-payment').value = payment; loadOrders(); } }, el('strong', { text: String(value) }), el('span', { text: label }));
    $('order-counts').replaceChildren(count(c.new, 'New (placed)', 'placed'), count(c.payments_to_check, 'Payments to check', '', 'submitted'), count(c.refunds_due, 'Refunds due', '', 'refund_due'), count(c.in_progress, 'In progress', 'active'), count(c.delivered_today, 'Delivered today', 'delivered'), count(c.total, 'All orders', ''));
    const rows = $('order-rows');
    if (!listed.length) {
      rows.replaceChildren(el('tr', {}, el('td', { colspan: 7, class: 'empty', text: 'No orders match.' })));
      return;
    }
    rows.replaceChildren(...listed.map((order) => {
      const items = order.items.reduce((sum, line) => sum + line.quantity, 0);
      return el('tr', { class: 'clickable', tabindex: '0', onclick: () => openOrder(order.id), onkeydown: (event) => { if (event.key === 'Enter') openOrder(order.id); } },
        el('td', {}, el('strong', { text: order.number }), order.shop ? el('span', { class: 'sub', text: order.shop.name }) : null),
        el('td', { class: 'hide-narrow', text: stamp(order.created_at) }),
        el('td', {}, el('span', { text: order.customer.name || 'Not given' }), el('span', { class: 'sub', text: order.customer.phone || '' })),
        el('td', { class: 'hide-narrow', text: items + (items === 1 ? ' item' : ' items') }),
        el('td', { text: money(order.total) }),
        el('td', {}, el('span', { class: 'pay ' + order.payment.status, text: paymentNames[order.payment.status] }), el('span', { class: 'sub', text: methodNames[order.payment.method] || '' })),
        el('td', {}, el('span', { class: 'status ' + order.status, text: statusNames[order.status] })),
      );
    }));
  }

  async function openOrder(id) {
    let order;
    try { order = await api('admin/orders/' + id); } catch (error) { return toast(error.message); }
    showOrder(order);
  }

  // What the shop can say about the money. The page only offers what the server allows now.
  const paymentStep = (order, to) => ({
    paid: ['Mark as paid', order.payment.method === 'mpesa' ? 'Only when you see the money in M-Pesa. The customer sees that the order is paid.' : 'The customer sees that the order is paid.'],
    unpaid: order.payment.status === 'submitted' ? ['Payment not found', 'The customer is asked to check the code and send it again. Your note tells them why.']
      : order.status === 'cancelled' ? ['No money had arrived', 'Use this when there is nothing to send back.'] : ['Undo: not paid', 'The order is shown as not paid again.'],
    refund_due: order.payment.status === 'refunded' ? ['Undo: refund still due', 'The customer sees that the refund is still to come.'] : ['Money arrived, refund due', 'Use this when the customer had already paid.'],
    refunded: ['Refund sent', 'Only after you sent ' + money(order.total) + ' back. The customer sees that the money is on its way back.'],
  })[to];

  function paymentBox(order) {
    const { method, status, code, next, events } = order.payment;
    const box = el('div', { class: 'payment-box' }, el('h3', { text: 'Payment' }),
      el('p', {}, el('span', { class: 'pay ' + status, text: paymentNames[status] }), ' ' + (methodNames[method] || 'No way to pay was chosen')));
    if (code) box.append(el('p', {}, 'M-Pesa code: ', el('strong', { text: code }), status === 'submitted' ? '. Compare it with the messages or the statement of your till.' : ''));
    if (order.payment.mpesa) box.append(el('p', { class: 'sub', text: 'To ' + order.payment.mpesa.kind + ' ' + order.payment.mpesa.number + (order.payment.mpesa.account ? ', account ' + order.payment.mpesa.account : '') }));
    if (method === 'mpesa' && (next.includes('paid') || (next.includes('refund_due') && status === 'unpaid'))) {
      box.append(el('label', {}, code ? 'Other M-Pesa code, if you see a different one' : 'M-Pesa code, if you see it', el('input', { id: 'payment-code', maxlength: '14', autocomplete: 'off', placeholder: '10 letters and digits' })));
    }
    if (next.length) box.append(el('div', { class: 'form-actions' }, ...next.map((to) => el('button', { type: 'button', class: to === 'paid' || to === 'refunded' ? 'primary' : '', text: paymentStep(order, to)[0], onclick: () => setPayment(to) }))));
    if (events.length) box.append(historyList(events, paymentNames, 'pay'));
    return box;
  }

  const historyList = (events, names, kind) => el('ul', { class: 'history' }, ...events.map((event) => el('li', {},
    el('span', { class: kind + ' ' + event.status, text: names[event.status] }),
    el('span', {}, el('span', { text: stamp(event.at) + ' · ' + event.actor.replace(/^(admin|shop):/, '') }), event.note ? el('small', { text: ' — ' + event.note }) : null))));

  function showOrder(order) {
    current = order;
    $('order-dialog-title').textContent = 'Order ' + order.number;
    const { phone } = order.customer;
    const customer = el('div', {}, el('h3', { text: 'Customer' }),
      el('p', { text: order.customer.name || 'Not given' }), phone ? el('p', {}, el('a', { href: 'tel:' + phone.replace(/[^\d+]/g, ''), text: phone })) : null,
      el('p', { class: 'sub', text: order.account ? 'Signed-in account' : 'Guest' }));
    const delivery = el('div', {}, el('h3', { text: 'Delivery' }), el('p', { text: order.customer.address || 'Not given' }), order.customer.note ? el('p', { class: 'sub', text: 'Note: ' + order.customer.note }) : null);
    const summary = el('div', {}, el('h3', { text: 'Status' }), el('p', {}, el('span', { class: 'status ' + order.status, text: statusNames[order.status] })),
      el('p', { class: 'sub', text: 'Placed ' + stamp(order.created_at) }), el('p', {}, el('strong', { text: money(order.total) })),
      el('p', { class: 'sub', text: order.delivery_fee === null ? 'Delivery cost: agree on it with the customer' : 'Delivery ' + money(order.delivery_fee) + ' included' }));
    const items = el('table', {}, el('thead', {}, el('tr', {}, el('th', { text: 'Product' }), el('th', { text: 'Shop' }), el('th', { text: 'Qty' }), el('th', { text: 'Price' }))),
      el('tbody', {}, ...order.items.map((line) => el('tr', {},
        el('td', {}, el('strong', { text: line.name }), el('span', { class: 'sub', text: line.product_id })),
        el('td', { text: line.shop_name || '—' }), el('td', { text: String(line.quantity) }), el('td', { text: money(line.price * line.quantity) })))));
    $('order-detail').replaceChildren(el('div', { class: 'detail-grid' }, summary, customer, delivery), el('div', { class: 'table-wrap' }, items), paymentBox(order),
      el('h3', { text: 'History' }), historyList(order.events, statusNames, 'status'));
    const form = $('order-form');
    formError(form, '');
    $('order-note').value = '';
    const finished = order.status === 'delivered' || order.status === 'cancelled';
    $('order-actions').hidden = finished && !order.payment.next.length;
    $('order-cancel').hidden = finished;
    $('order-next').hidden = !order.next_status;
    if (order.next_status) {
      $('order-next').textContent = 'Mark as ' + statusNames[order.next_status].toLowerCase();
      $('order-next').dataset.status = order.next_status;
    }
    if (!$('order-dialog').open) $('order-dialog').showModal();
  }

  // Sends one change of the open order. Someone else may have been quicker: then the order is shown
  // as it is now, with the reason.
  async function changeOrder(path, json, done) {
    const buttons = $('order-form').querySelectorAll('button:not([data-close])');
    const typed = json.code && $('payment-code')?.value;
    const note = $('order-note').value;
    for (const control of buttons) control.disabled = true;
    try {
      showOrder(await api('admin/orders/' + current.id + path, { method: 'PUT', json: { ...json, note } }));
      toast(current.number + ': ' + done + '.');
      loadOrders({ quiet: true });
    } catch (error) {
      if (error.status === 409) {
        await api('admin/orders/' + current.id).then(showOrder, () => {});
        // What was typed is still there for the next try.
        $('order-note').value = note;
        if (typed && $('payment-code')) $('payment-code').value = typed;
      }
      formError($('order-form'), error.message);
    } finally {
      for (const control of buttons) control.disabled = false;
    }
  }

  async function setOrderStatus(status) {
    const { number } = current;
    const cancelling = status === 'cancelled';
    const paid = ['submitted', 'paid'].includes(current.payment.status);
    const step = 'Mark as ' + statusNames[status].toLowerCase();
    const ok = await confirmAction(cancelling ? 'Cancel ' + number + '?' : 'Mark ' + number + ' as ' + statusNames[status].toLowerCase() + '?',
      cancelling ? 'The customer sees the order as cancelled' + (paid ? ' and that you owe a refund' : '') + '. The products go back into stock. This cannot be undone.' : 'The customer sees this on their order straight away.',
      cancelling ? 'Cancel order' : step);
    if (ok) await changeOrder('', { status }, statusNames[status]);
  }

  async function setPayment(status) {
    const [title, text] = paymentStep(current, status);
    const code = $('payment-code')?.value || '';
    if (await confirmAction(title + '?', text, title)) await changeOrder('/payment', { status, code }, paymentNames[status]);
  }
  // Enter in the field for the code would close the order and lose what was typed.
  $('order-form').addEventListener('submit', (event) => event.preventDefault());
  $('order-next').addEventListener('click', () => setOrderStatus($('order-next').dataset.status));
  $('order-cancel').addEventListener('click', () => setOrderStatus('cancelled'));
  $('order-search').addEventListener('input', debounce(() => loadOrders()));
  $('order-more').addEventListener('click', () => loadOrders({ older: true }));
  // New orders appear by themselves while the list is open.
  setInterval(() => {
    const reading = document.hidden || $('orders-view').hidden || $('console').hidden || document.querySelector('dialog[open]') || listed.length > 100;
    if (!reading) loadOrders({ quiet: true });
  }, 30_000);
  for (const id of ['order-status', 'order-payment', 'order-shop', 'order-from', 'order-to']) $(id).addEventListener('change', () => loadOrders());
  $('order-clear').addEventListener('click', () => {
    for (const id of ['order-search', 'order-status', 'order-payment', 'order-shop', 'order-from', 'order-to']) $(id).value = '';
    loadOrders();
  });

  async function loadOrderShops() {
    try {
      const all = (await api('admin/shops')).shops;
      const select = $('order-shop');
      const chosen = select.value;
      select.replaceChildren(el('option', { value: '', text: 'All shops' }), ...all.map((shop) => el('option', { value: String(shop.id), text: shop.name })));
      select.value = chosen;
    } catch {}
  }

  /* ---------- page ---------- */

  function showTab(name) {
    for (const tab of ['shops', 'orders', 'users']) {
      $('tab-' + tab).setAttribute('aria-selected', String(tab === name));
      $(tab + '-view').hidden = tab !== name;
    }
    if (name === 'users') loadUsers();
    if (name === 'orders') { loadOrderShops(); loadOrders(); }
  }
  $('tab-shops').addEventListener('click', () => showTab('shops'));
  $('tab-orders').addEventListener('click', () => showTab('orders'));
  $('tab-users').addEventListener('click', () => showTab('users'));
  $('new-shop').addEventListener('click', () => openShop(null));
  $('new-product').addEventListener('click', () => openProduct(null));
  for (const close of document.querySelectorAll('[data-close]')) close.addEventListener('click', () => close.closest('dialog').close());

  function debounce(action) {
    let timer;
    return () => { clearTimeout(timer); timer = setTimeout(action, 220); };
  }
  $('shop-search').addEventListener('input', debounce(() => loadShops().catch((error) => toast(error.message))));
  $('user-search').addEventListener('input', debounce(loadUsers));

  $('logout').addEventListener('click', async () => {
    try { await fetch('api/auth/logout', { method: 'POST' }); } catch {}
    try { localStorage.removeItem('customize-account-name'); } catch {}
    location.href = 'auth.html?next=admin';
  });

  (async function start() {
    try {
      const response = await fetch('api/auth/me');
      if (!response.ok) throw new Error();
      me = (await response.json()).user;
    } catch {
      return showGate('offline');
    }
    if (!me) return showGate('login');
    $('who').textContent = me.name;
    $('logout').hidden = false;
    if (me.role === 'shopper') return showGate('forbidden');
    $('tab-users').hidden = $('new-shop').hidden = $('shop-search').hidden = !isAdmin();
    $('console-title').textContent = isAdmin() ? 'Shop admin' : 'My shop';
    $('gate').hidden = true;
    $('console').hidden = false;
    try {
      await loadShops();
      if (shops.length === 1) await selectShop(shops[0], false);
    } catch (error) { toast(error.message); }
  })();
})();
