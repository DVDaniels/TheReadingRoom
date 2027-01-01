// Arrow keys never type anything (David, Jan 1, 2027: boxes in a note's title when pressing the left arrow).
// On the Mac, an arrow key with nowhere to go (left at the start of a box, right at the end), and Home, End or a
// function key, can be handed back by the web view to the window around it, which treats the key as text. The Mac's
// private codes for those keys (left arrow is U+F702) then land in the box and show as empty squares.
// No real typing makes these characters, so they're refused here. Every page of the app loads this file, and so do
// the web, share and live chat windows (lib.rs). The Apple logo (U+F8FF, ⌥⇧K) is real typing and stays.
(() => {
  const KEYS = '\\uF700-\\uF747\\x1C-\\x1F', only = new RegExp(`^[${KEYS}]+$`), any = new RegExp(`[${KEYS}]`), all = new RegExp(`[${KEYS}]`, 'g');
  addEventListener('beforeinput', e => { if (e.data && only.test(e.data)) { e.preventDefault(); e.stopImmediatePropagation(); } }, true);
  // In case one gets in without asking first: take it out before anything saves it, and leave the cursor where it was
  addEventListener('input', e => {
    const t = e.target;
    if (t?.matches?.('input, textarea')) {
      if (!any.test(t.value)) return;
      const v = t.value; let at = null; try { at = t.selectionStart; } catch { /* a kind of box without a cursor position */ }
      t.value = v.replace(all, '');
      if (at != null) { const n = v.slice(0, at).replace(all, '').length; t.setSelectionRange(n, n); }
    } else if (t?.isContentEditable) {
      const s = getSelection(), n = s?.anchorNode; if (n?.nodeType !== 3 || !any.test(n.data)) return;
      const at = n.data.slice(0, s.anchorOffset).replace(all, '').length;
      n.data = n.data.replace(all, ''); s.collapse(n, at);
    }
  }, true);
})();
