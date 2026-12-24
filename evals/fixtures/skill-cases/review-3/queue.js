// A small in-memory work queue.
const items = [];

export const add = (item) => items.push(item);

// Run the handler over every item. An item leaves only after it succeeded.
export async function drain(handler) {
  while (items.length > 0) {
    await handler(items[0]);
    items.shift();
  }
}

// The newest n items, oldest first.
export function tail(n) {
  const from = Math.max(items.length - n, 0);
  return items.slice(Math.max(from - 1, 0));
}
