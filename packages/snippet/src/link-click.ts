/** How far the pointer may move in a click, CSS px. */
const STILL = 4;

/**
 * Whether the click `ev` can follow a link: `down` is the pointer-down before it. The end
 * of a drag is a click too for the browser, but it selects. The second click of a double
 * one would open an address twice, or follow what the first one has brought there.
 */
export function followsLink(down: MouseEvent | null, ev: MouseEvent): boolean {
  if (ev.detail > 1) return false;
  return !down || Math.hypot(ev.clientX - down.clientX, ev.clientY - down.clientY) <= STILL;
}
