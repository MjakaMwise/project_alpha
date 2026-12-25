// Talks to the server of the shop. Loaded before the other scripts of a page.
(function () {
  // A shop to try out: nobody receives the orders, and the pages say so. The server sets the mark.
  window.customizeDemo = 'demo' in document.documentElement.dataset;

  const json = (method, body) => ({ method, headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });

  // Earlier versions named this browser with an id kept here. The server now knows it by a cookie,
  // so what was saved under the old id is handed over once.
  let handedOver;
  async function handOver() {
    let device = null;
    try { device = localStorage.getItem('customize-shopper'); } catch {}
    if (!device) return;
    const r = await fetch('api/guest', json('POST', { device }));
    if (r.ok || r.status === 400) localStorage.removeItem('customize-shopper');
  }

  // Reads api/<path>, or sends `body` to it. A refusal becomes an Error with the sentence for people
  // and what else the server said, for example the number still in stock. No answer means no status.
  window.customizeApi = async function (path, body, method = 'POST') {
    await (handedOver ??= handOver().catch(() => {}));
    let response, answer;
    try {
      response = await fetch('api/' + path, body && json(method, body));
      answer = await response.json();
    } catch {
      if (!response) throw new Error('Could not reach the shop. Check your connection and try again.');
    }
    if (response.ok && answer) return answer;
    const { error, ...details } = answer || {};
    throw Object.assign(new Error(error || 'Something went wrong. Try again.'), details, { status: response.status });
  };

  // How to reach the shop, when it gave a WhatsApp number.
  window.customizeWhatsApp = function (number, text) {
    const link = document.createElement('a');
    link.href = 'https://wa.me/' + number + (text ? '?text=' + encodeURIComponent(text) : '');
    link.target = '_blank';
    link.rel = 'noopener';
    link.textContent = 'WhatsApp +' + number;
    return link;
  };
})();
