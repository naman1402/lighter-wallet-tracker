/** A public wallet that trades around the clock, for trying the dashboard. */
export const EXAMPLE_WALLET = "0x8555a622ebef977cb58882c714780107d7dcc4e6";

/** The tracker's lookup key, or null when it would refuse the address. */
export function normalizeAddress(input: string): string | null {
  const address = input.trim();
  return /^0x[0-9a-f]{40}$/i.test(address) ? address.toLowerCase() : null;
}
