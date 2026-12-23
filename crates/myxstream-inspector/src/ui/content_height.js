(() => {
  const body = document.body;
  const viewport = window.innerHeight;
  if (!body) return [0, viewport, 0];

  const range = document.createRange();
  const replaced = 'input,select,textarea,button,img,svg,canvas,video,audio,iframe,object,embed,progress,meter,hr';
  const pixels = value => parseFloat(value) || 0;
  const scrolling = document.scrollingElement;

  function extent(element, scroll) {
    const style = getComputedStyle(element);
    if (style.display === 'none' || style.position === 'fixed') return 0;

    const painted = style.visibility === 'visible';
    if (painted && element.matches(replaced)) {
      const rect = element.getBoundingClientRect();
      if (rect.height > 0) return rect.bottom + scroll + pixels(style.marginBottom);
    }

    // Wrapper boxes and scrollHeight can include a viewport-height floor.
    // Walk through them to the actual controls and text, undoing each
    // ancestor's scroll displacement before measuring its content.
    const childScroll = scroll + (element === scrolling ? 0 : element.scrollTop);
    let bottom = 0;
    const assigned = element instanceof HTMLSlotElement && element.assignedNodes({ flatten: true });
    const children = assigned?.length ? assigned : (element.shadowRoot || element).childNodes;
    for (const child of children) {
      if (child.nodeType === Node.ELEMENT_NODE) {
        bottom = Math.max(bottom, extent(child, childScroll));
      } else if (painted && child.nodeType === Node.TEXT_NODE && child.textContent.trim()) {
        range.selectNodeContents(child);
        for (const line of range.getClientRects()) {
          bottom = Math.max(bottom, line.bottom + childScroll);
        }
      }
    }
    if (!bottom) return 0;
    return bottom + pixels(style.paddingBottom) + pixels(style.borderBottomWidth)
      + pixels(style.marginBottom);
  }

  const style = getComputedStyle(body);
  const inset = body.getBoundingClientRect().left + window.scrollX
    + pixels(style.borderLeftWidth) + pixels(style.paddingLeft);
  return [
    Math.ceil(Math.max(0, extent(body, window.scrollY))),
    viewport,
    Math.round(Math.max(0, Math.min(inset, window.innerWidth / 2))),
  ];
})()
