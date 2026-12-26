const root = document.documentElement;
document.querySelector('.theme').addEventListener('click', () => {
  root.dataset.theme = root.dataset.theme === 'light' ? 'dark' : 'light';
  try { localStorage.setItem('theme', root.dataset.theme); } catch {}
});
for (const box of document.querySelectorAll('.code')) {
  const code = box.querySelector('code');
  const b = document.createElement('button');
  b.type = 'button'; b.className = 'copy'; b.textContent = 'Copy';
  b.addEventListener('click', async () => {
    try { await navigator.clipboard.writeText(code.textContent.trimEnd()); b.textContent = 'Copied'; }
    catch { getSelection().selectAllChildren(code); b.textContent = 'Selected'; }
    setTimeout(() => (b.textContent = 'Copy'), 1500);
  });
  box.append(b);
}
const tip = document.createElement('div');
tip.className = 'tip'; tip.hidden = true; document.body.append(tip);
for (const g of document.querySelectorAll('[data-tip]')) {
  g.addEventListener('pointermove', (e) => {
    tip.textContent = g.dataset.tip; tip.hidden = false;
    const w = tip.offsetWidth;
    tip.style.left = `${Math.min(Math.max(8, e.clientX - w / 2), innerWidth - w - 8)}px`;
    tip.style.top = `${e.clientY - tip.offsetHeight - 14}px`;
  });
  g.addEventListener('pointerleave', () => (tip.hidden = true));
}
