// Runs in the page only when Seton asks. Its last expression is the result.
(() => {
  const selection = getSelection();
  const quote = selection?.toString().trim();
  if (!quote || !selection.rangeCount) return null;

  const encode = (text) => encodeURIComponent(text).replaceAll("-", "%2D");
  const directive = ({ prefix, textStart, textEnd, suffix }) =>
    [
      prefix && `${encode(prefix)}-`,
      encode(textStart),
      textEnd && encode(textEnd),
      suffix && `-${encode(suffix)}`,
    ]
      .filter(Boolean)
      .join(",");

  // Good enough when the generator gives up: first match of the outer words.
  const roughly = () => {
    const words = quote.split(/\s+/);
    if (words.length <= 10 && !quote.includes("\n")) return { textStart: words.join(" ") };
    const lines = quote.split(/\n+/).map((line) => line.trim()).filter(Boolean);
    return {
      textStart: lines[0].split(/\s+/).slice(0, 5).join(" "),
      textEnd: lines.at(-1).split(/\s+/).slice(-5).join(" "),
    };
  };

  let target;
  try {
    setonFragments.setTimeout(150);
    const range = selection.getRangeAt(0).cloneRange();
    const { status, fragment } = setonFragments.generateFragmentFromRange(range);
    if (status === 0) target = fragment;
  } catch {
    // Fall through to the rough link.
  }
  // Seton keeps 4,000 characters; do not ship a whole selected book.
  return { quote: quote.slice(0, 16000), directive: directive(target ?? roughly()) };
})();
