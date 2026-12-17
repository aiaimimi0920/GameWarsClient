export function element(text = "") {
  return {
    textContent: text, value: "", dataset: {}, children: [], attributes: new Map(), events: new Map(), replacements: 0,
    append(...children) { this.children.push(...children); },
    replaceChildren(...children) { this.children = children; this.replacements++; },
    setAttribute(key, value) { this.attributes.set(key, value); },
    getAttribute(key) { return this.attributes.get(key) ?? null; },
    hasAttribute(key) { return this.attributes.has(key); },
    removeAttribute(key) { this.attributes.delete(key); },
    addEventListener(key, callback) { this.events.set(key, callback); },
    focus() {},
  };
}
export function elements() {
  const nodes = new Map();
  return { nodes, el: (id) => {
    if (!nodes.has(id)) nodes.set(id, element());
    return nodes.get(id);
  } };
}
export const settle = () => new Promise(resolve => setImmediate(resolve));
export function deferred() {
  let resolve, reject;
  const promise = new Promise((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}
