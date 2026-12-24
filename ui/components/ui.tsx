import { sign } from "../lib/decimal.ts";
import { signedUsd } from "../lib/format.ts";

/** A signed amount, coloured by its sign. The exact figure is in the tooltip. */
export function Signed({ value, format = signedUsd }: { value: string; format?: (value: string) => string }) {
  const tone = { "-1": "down", "0": undefined, "1": "up" }[sign(value)];
  return <span className={tone} title={value}>{format(value)}</span>;
}

export function Select<T extends string>(props: {
  label: string;
  value: T;
  options: readonly (readonly [T, string])[];
  onChange: (value: T) => void;
}) {
  return (
    <select aria-label={props.label} value={props.value} data-set={props.value !== ""} onChange={(e) => props.onChange(e.target.value as T)}>
      {props.options.map(([value, text]) => <option key={value} value={value}>{text}</option>)}
    </select>
  );
}
