// What jsdom lacks that @spiraldb/react's overlays use: the popover API, animations, layout and
// scrolling. Assigned rather than filled in, since jsdom has some of them without the parts that
// matter. Tests that run in Node, without a DOM, skip them.
if (typeof window !== "undefined") {
  HTMLElement.prototype.showPopover = function () {};
  HTMLElement.prototype.hidePopover = function () {};
  Element.prototype.getAnimations = () => [];
  Element.prototype.scrollIntoView = function () {};
  Element.prototype.checkVisibility = () => true;
  Element.prototype.getClientRects = () => [] as unknown as DOMRectList;
  document.elementFromPoint = () => null;
  document.elementsFromPoint = () => [];
  // jsdom has no CSS namespace; UI SDK calls CSS.escape for label lookups and CSS.supports for feature checks.
  globalThis.CSS ??= {
    escape: (value: string) => value.replace(/[^\w-]/g, (c) => `\\${c}`),
    supports: () => false,
  } as unknown as typeof CSS;
  globalThis.ResizeObserver ??= class {
    observe() {}
    unobserve() {}
    disconnect() {}
  };
  document.head.append(
    Object.assign(document.createElement("style"), {
      textContent: "[popover] { display: block !important }",
    }),
  );
}
