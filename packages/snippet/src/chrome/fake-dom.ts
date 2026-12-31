/** As much of a DOM as the tests of the chrome take (node env; not part of the package). */

export type Listener = (ev: Record<string, unknown>) => void;

export class Target {
  listeners = new Map<string, Set<Listener>>();
  addEventListener(type: string, cb: Listener): void {
    this.listeners.set(type, (this.listeners.get(type) ?? new Set()).add(cb));
  }
  removeEventListener(type: string, cb: Listener): void {
    this.listeners.get(type)?.delete(cb);
  }
  fire(type: string, ev: Record<string, unknown> = {}): void {
    for (const cb of [...(this.listeners.get(type) ?? [])]) cb({ preventDefault() {}, ...ev });
  }
}

/** The element that has the focus. */
export const keyboard: { at: El | null } = { at: null };

export class El extends Target {
  className = "";
  tag = "";
  nodes: (El | string)[] = [];
  parent: El | null = null;
  attrs = new Map<string, string>();
  style: Record<string, unknown> = { setProperty: () => {} };
  hidden = false;
  tabIndex = -1;
  scrollTop = 0;
  offsetWidth = 200;
  offsetHeight = 100;
  box = { left: 0, top: 0, width: 0, height: 0 };
  get children(): El[] {
    return this.nodes.filter((n) => n instanceof El);
  }
  get childElementCount(): number {
    return this.children.length;
  }
  get dataset(): Record<string, string | undefined> {
    return { id: this.attrs.get("data-id") };
  }
  get textContent(): string {
    return this.nodes.map((n) => (typeof n === "string" ? n : n.textContent)).join("");
  }
  set textContent(text: string) {
    this.nodes = [text];
  }
  setAttribute(name: string, value: string): void {
    this.attrs.set(name, value);
  }
  getAttribute(name: string): string | null {
    return this.attrs.get(name) ?? null;
  }
  removeAttribute(name: string): void {
    this.attrs.delete(name);
  }
  toggleAttribute(name: string, on: boolean): void {
    if (on) this.attrs.set(name, "");
    else this.attrs.delete(name);
  }
  append(...nodes: (El | string)[]): void {
    for (const node of nodes) {
      if (node instanceof El) node.parent = this;
      this.nodes.push(node);
    }
  }
  replaceChildren(...nodes: (El | string)[]): void {
    this.nodes = [];
    this.append(...nodes);
  }
  remove(): void {
    if (this.parent) this.parent.nodes = this.parent.nodes.filter((n) => n !== this);
    this.parent = null;
  }
  querySelectorAll(selector: string): El[] {
    const own = this.children.filter((c) => `.${c.className}` === selector);
    return [...own, ...this.children.flatMap((c) => c.querySelectorAll(selector))];
  }
  getBoundingClientRect(): El["box"] {
    return this.box;
  }
  scrollIntoView(): void {}
  focus(): void {
    keyboard.at = this;
  }
}

export function installDocument(): void {
  (globalThis as { document?: unknown }).document = {
    createElement: (tag: string) => Object.assign(new El(), { tag }),
    createElementNS: (_: string, tag: string) => Object.assign(new El(), { tag }),
    createTextNode: (text: string) => text,
  };
}

export function removeDocument(): void {
  delete (globalThis as { document?: unknown }).document;
}
