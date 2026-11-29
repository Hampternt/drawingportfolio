// Blueprints: the token panel's Copy button (/blueprints/tokens), and the
// shown-once token leaving the page when the owner does.
//
// Listeners on the document and window, bound once. The page arrives by
// hx-boost as often as by a full load, and a boosted swap runs this file
// again: the flag keeps a second listener from being added, and because the
// listener looks the button up at click time there is nothing to rebind or
// tear down when the body is swapped.
(function () {
  'use strict';
  if (window.__bpTokensBound) return;
  window.__bpTokensBound = true;

  document.addEventListener('click', function (e) {
    var btn = e.target.closest ? e.target.closest('[data-bp-copy]') : null;
    if (!btn) return;
    var source = document.getElementById(btn.getAttribute('data-bp-copy'));
    if (!source || !navigator.clipboard) return;
    navigator.clipboard.writeText(source.textContent.trim()).then(function () {
      btn.textContent = 'Copied';
    }, function () {
      // Refused (no permission, or not a secure context): the token is on
      // the page to select by hand, so say nothing and change nothing.
    });
  });

  // Leaving by a full navigation (a link htmx does not boost, the address
  // bar) can freeze this page in the browser's back/forward cache, token and
  // all, and Back would show it again without asking the server. The token
  // goes before the page is frozen; the label and "shown once" go with it.
  window.addEventListener('pagehide', function () {
    document.querySelectorAll('.bp-minted').forEach(function (m) { m.remove(); });
  });
})();
