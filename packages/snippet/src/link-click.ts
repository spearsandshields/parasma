/** How far the pointer may move in a click, CSS px. */
const STILL = 4;

/** Whether the pointer that went down with `down` has stayed there until `ev`. */
export function isStill(down: MouseEvent | null, ev: MouseEvent): boolean {
  return !down || Math.hypot(ev.clientX - down.clientX, ev.clientY - down.clientY) <= STILL;
}

/**
 * Whether the click `ev` can follow a link: `down` is the pointer-down before it. The end
 * of a drag is a click too for the browser, but it selects. The second click of a double
 * one would open an address twice, or follow what the first one has brought there.
 */
export function followsLink(down: MouseEvent | null, ev: MouseEvent): boolean {
  return ev.detail <= 1 && isStill(down, ev);
}
