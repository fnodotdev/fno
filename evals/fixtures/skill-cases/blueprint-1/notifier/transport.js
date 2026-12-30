// The one place that talks to the push, email and chat gateways.
export function push(user, channel, text) {
  globalThis.gateway.post(`/${channel}/${user}`, text);
}
