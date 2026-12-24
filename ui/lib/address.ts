/** The tracker's lookup key, or null when it would refuse the address. */
export function normalizeAddress(input: string): string | null {
  const address = input.trim();
  return /^0x[0-9a-f]{40}$/i.test(address) ? address.toLowerCase() : null;
}
