// Blueprints: the token panel's Copy button (/blueprints/tokens).
//
// One click listener on the document, bound once. The page arrives by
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
})();
