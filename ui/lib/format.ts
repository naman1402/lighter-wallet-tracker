const formatter = (options: Intl.NumberFormatOptions) => {
  const format = new Intl.NumberFormat("en-US", options);
  // Intl reads decimal strings exactly. The minus sign is as wide as the plus.
  return (value: string | number) => format.format(value as Intl.StringNumericLiteral).replace("-", "−");
};

const usdStyle = { style: "currency", currency: "USD" } as const;

export const usd = formatter(usdStyle);
/** For amounts that are often below a cent, such as funding. */
export const fineUsd = formatter({ ...usdStyle, signDisplay: "exceptZero", minimumFractionDigits: 4 });
const signedCents = formatter({ ...usdStyle, signDisplay: "exceptZero" });
/** To the cent, or finer when cents would show an amount as zero. */
export const signedUsd = (value: string) =>
  (Number(value) !== 0 && Math.abs(Number(value)) < 0.01 ? fineUsd : signedCents)(value);
export const compactUsd = formatter({ ...usdStyle, notation: "compact", maximumFractionDigits: 2, minimumFractionDigits: 0 });
export const signedCompactUsd = formatter({
  ...usdStyle,
  notation: "compact",
  signDisplay: "exceptZero",
  maximumFractionDigits: 2,
  minimumFractionDigits: 0,
});
/** All digits as sent. */
export const quantity = formatter({ maximumFractionDigits: 20 });
export const derivedPrice = formatter({ minimumSignificantDigits: 5, maximumSignificantDigits: 6 });
export const signedPercent = formatter({ style: "percent", signDisplay: "exceptZero", minimumFractionDigits: 2, maximumFractionDigits: 2 });
export const rate = formatter({ style: "percent", signDisplay: "exceptZero", minimumFractionDigits: 4, maximumFractionDigits: 6 });
export const multiple = formatter({ maximumFractionDigits: 2 });

export const shortAddress = (address: string) => `${address.slice(0, 6)}…${address.slice(-4)}`;

const dates = (options: Intl.DateTimeFormatOptions) => {
  const format = new Intl.DateTimeFormat("en-US", { hourCycle: "h23", ...options });
  return (milliseconds: number) => format.format(milliseconds);
};

export const clock = dates({ hour: "2-digit", minute: "2-digit", second: "2-digit" });
export const dateTime = dates({ month: "short", day: "2-digit", hour: "2-digit", minute: "2-digit", second: "2-digit" });
export const hour = dates({ month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });
export const time = dates({ hour: "2-digit", minute: "2-digit" });
// Daily buckets start at midnight UTC, which is another date in half of the world.
export const utcDay = dates({ month: "short", day: "numeric", timeZone: "UTC" });
export const utcDate = dates({ month: "short", day: "numeric", year: "numeric", timeZone: "UTC" });
export const utcMonth = dates({ month: "short", year: "numeric", timeZone: "UTC" });
