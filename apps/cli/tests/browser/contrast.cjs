// Puts `contrastOf` into each page of a context: the contrast of an element's
// text by the WCAG formula, with what the browser paints. A parent that is
// see-through fades the text and its ground together. There is none for text
// that does not show.
module.exports = (context) => context.addInitScript(() => {
  const paint = (value) => {
    const n = (value.match(/-?[\d.]+(?:e-?\d+)?/g) || []).map(Number);
    if (value.startsWith("color(srgb")) return [n[0] * 255, n[1] * 255, n[2] * 255, n[3] ?? 1];
    if (!value.startsWith("rgb")) throw new Error("no known color: " + value);
    return [n[0], n[1], n[2], n[3] ?? 1];
  };
  const over = (top, under, alpha) => under.map((v, i) => top[i] * alpha + v * (1 - alpha));
  const light = (c) => {
    const [r, g, b] = c.map((v) => (v /= 255) <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  window.contrastOf = (el) => {
    const line = [];
    for (let up = el; up; up = up.parentElement || up.getRootNode().host) line.unshift(getComputedStyle(up));
    if (line.some((style) => +style.opacity === 0)) return null;
    // The ground and the ink of the text, from the page down to the element.
    const painted = (at, under) => {
      const style = line[at], fill = paint(style.backgroundColor);
      const ground = over(fill, under, fill[3]);
      const ink = paint(style.color);
      const both = at === line.length - 1 ? [ground, over(ink, ground, ink[3])] : painted(at + 1, ground);
      return both.map((color) => over(color, under, +style.opacity));
    };
    const [a, b] = painted(0, [255, 255, 255]).map(light).sort((x, y) => y - x);
    return (a + 0.05) / (b + 0.05);
  };
});
