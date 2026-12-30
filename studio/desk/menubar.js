// The menu bar: every entry presses a button that is on the page, so each command exists once.

/** `menu(button, panel)` makes one drop-down. `tool(name)` opens a tool, `tab(name)` a panel. */
export function createMenuBar({ $, menu, tool, tab }) {
  const bar = $('menubar'), heads = [...bar.querySelectorAll('.head')];
  const menus = heads.map(head => menu(head, head.nextElementSibling));
  const isOpen = head => !head.nextElementSibling.hidden;

  function fresh(panel) {
    for (const item of panel.querySelectorAll('[data-press]')) {
      const button = $(item.dataset.press);
      item.disabled = button.disabled || button.closest('[hidden]') !== null && !button.closest('#library');
    }
    if (document.body.classList.contains('drawing')) for (const item of panel.querySelectorAll('[data-press=schema]')) item.disabled = false;
    $('copy-code').disabled = $('code').hidden && !document.body.classList.contains('drawing');
  }
  function go(at) {
    const head = heads[(at + heads.length) % heads.length];
    for (const other of heads) if (isOpen(other)) menus[heads.indexOf(other)].shut();
    head.click();
  }
  heads.forEach((head, at) => {
    head.addEventListener('click', () => fresh(head.nextElementSibling), true);
    // With one menu open, the pointer goes along the bar as in every desktop program.
    head.addEventListener('pointerenter', event => { if (event.pointerType === 'mouse' && !isOpen(head) && heads.some(isOpen)) go(at); });
    head.parentElement.addEventListener('keydown', event => {
      const way = { ArrowRight: 1, ArrowLeft: -1 }[event.key];
      if (way && isOpen(head)) go(at + way);
      else if (way) heads[(at + way + heads.length) % heads.length].focus();
      else if (event.key === 'ArrowDown' && !isOpen(head) && document.activeElement === head) head.click();
      else return;
      event.preventDefault();
    });
  });
  bar.addEventListener('click', event => {
    const item = event.target.closest('[role=menuitem]');
    if (!item || item.disabled) return;
    menus[heads.indexOf(item.closest('.hold').querySelector('.head'))].shut();
    if (item.dataset.press) $(item.dataset.press).click();
    if (item.dataset.tool) tool(item.dataset.tool, item.dataset.kit);
    if (item.dataset.panel) tab(item.dataset.panel);
  });
}
