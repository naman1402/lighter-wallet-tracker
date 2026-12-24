// Exact sums over decimal strings, as fixed-point integers.

/** The most fraction digits the tracker's decimal type can hold. */
const SCALE = 28;

function parse(value: string): bigint {
  const negative = value.startsWith("-");
  const [whole, fraction = ""] = value.slice(negative ? 1 : 0).split(".");
  const units = BigInt(whole + fraction.padEnd(SCALE, "0"));
  return negative ? -units : units;
}

function print(units: bigint): string {
  const digits = (units < 0n ? -units : units).toString().padStart(SCALE + 1, "0");
  const text = `${digits.slice(0, -SCALE)}.${digits.slice(-SCALE)}`.replace(/\.?0+$/, "");
  return units < 0n ? `-${text}` : text;
}

export function sum(values: Iterable<string>): string {
  let total = 0n;
  for (const value of values) total += parse(value);
  return print(total);
}

export function negate(value: string): string {
  return print(-parse(value));
}

export function subtract(a: string, b: string): string {
  return print(parse(a) - parse(b));
}

export function sign(value: string): -1 | 0 | 1 {
  if (!/[1-9]/.test(value)) return 0;
  return value.startsWith("-") ? -1 : 1;
}
