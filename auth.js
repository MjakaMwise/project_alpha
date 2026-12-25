'use strict';
// Log in, create an account, or choose a new password with a link from the shop (auth.html#reset=...).
// Talks to the Rust server's /api/auth endpoints; the session is an httpOnly cookie.
(function () {
  const $ = (id) => document.getElementById(id);
  const params = new URLSearchParams(location.search);
  const message = $('auth-message');
  const next = params.get('next') === 'admin' ? 'admin.html' : './';

  const offline = 'Could not reach the shop. Check your connection and try again.';
  function fail(text) {
    message.textContent = text;
    message.className = 'message';
    message.hidden = false;
  }

  function show(mode) {
    const signup = mode === 'signup';
    $('tab-login').setAttribute('aria-selected', String(!signup));
    $('tab-signup').setAttribute('aria-selected', String(signup));
    $('login-form').hidden = signup;
    $('signup-form').hidden = !signup;
    $('auth-title').textContent = signup ? 'Create your account' : 'Welcome back';
    document.title = (signup ? 'Create account' : 'Log in') + ' · Customize';
    message.hidden = true;
    history.replaceState(null, '', signup ? '?mode=signup' + (params.get('next') ? '&next=' + params.get('next') : '') : location.pathname + (params.get('next') ? '?next=' + params.get('next') : ''));
  }
  $('tab-login').addEventListener('click', () => show('login'));
  $('tab-signup').addEventListener('click', () => show('signup'));

  const post = (path, data) => fetch('api/auth/' + path, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(data),
  });

  // Someone opened a link for a new password: say whose it is, or that it no longer works.
  let token = null;
  async function openLink() {
    token = new URLSearchParams(location.hash.slice(1)).get('reset');
    $('auth-tabs').hidden = Boolean(token);
    $('reset-form').hidden = true;
    if (!token) return show(params.get('mode') === 'signup' ? 'signup' : 'login');
    $('login-form').hidden = $('signup-form').hidden = message.hidden = true;
    $('auth-title').textContent = 'Choose a new password';
    document.title = 'New password · Customize';
    try {
      const response = await post('reset/check', { token });
      const body = await response.json().catch(() => ({}));
      if (!response.ok) {
        $('auth-tabs').hidden = false;
        show('login');
        return fail(body.error || 'Something went wrong. Try again.');
      }
      $('reset-for').textContent = 'For ' + body.name + ' (' + body.email + ').';
      $('reset-form').hidden = false;
      $('reset-form').password.focus();
    } catch {
      fail(offline);
    }
  }
  window.customizeApi('auth/me').then(({ whatsapp }) => {
    if (whatsapp) $('forgot').append(' ', window.customizeWhatsApp(whatsapp, 'I forgot my password'));
  }).catch(() => {});
  addEventListener('hashchange', openLink);
  openLink();

  async function submit(form, path) {
    message.hidden = true;
    const data = Object.fromEntries(new FormData(form));
    for (const input of form.querySelectorAll('input')) {
      if (!input.value.trim()) { input.focus(); return fail('Fill in every field.'); }
    }
    if (path !== 'login' && data.password.length < 8) return fail('Use a password of at least 8 characters.');
    if (path === 'reset') data.token = token;
    const send = form.querySelector('button[type="submit"]');
    send.disabled = true;
    try {
      const response = await post(path, data);
      const body = await response.json().catch(() => ({}));
      if (!response.ok) return fail(body.error || 'Something went wrong. Try again.');
      try { localStorage.setItem('customize-account-name', body.user.name); } catch {}
      location.href = next;
    } catch {
      fail(offline);
    } finally {
      send.disabled = false;
    }
  }
  $('login-form').addEventListener('submit', (event) => { event.preventDefault(); submit(event.target, 'login'); });
  $('signup-form').addEventListener('submit', (event) => { event.preventDefault(); submit(event.target, 'signup'); });
  $('reset-form').addEventListener('submit', (event) => { event.preventDefault(); submit(event.target, 'reset'); });
})();
